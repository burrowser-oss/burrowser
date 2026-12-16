//! Conversation adapters: start an agent on a prompt and stream normalized events.

use crate::claude::{self, ClaudeRun, StreamParser};
use crate::types::{AgentError, AgentId, ChatEvent, McpEndpoint};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Recorded Claude Code session used by the mock adapter and UI development.
pub const FIXTURE_INBOX: &str = include_str!("../fixtures/claude-inbox.jsonl");

#[derive(Debug, Clone)]
pub struct RunRequest {
    pub prompt: String,
    /// Display names of the identities the agent may use in this run (at least one). The MCP
    /// token in `endpoint` is limited to the same identities.
    pub identities: Vec<String>,
    pub endpoint: McpEndpoint,
    /// Agent session to continue.
    pub resume: Option<String>,
    /// The project the run belongs to; None for runs outside any project.
    pub project: Option<RunProject>,
    /// The prompt for a fresh session when `resume` names one the agent cannot find (a task
    /// continuation's "go on" means nothing there). None: the same prompt again.
    pub fresh_prompt: Option<String>,
    /// English name of the language the person reads (None for English). Only the agent's
    /// messages for the person follow it; everything else the agent sees stays English.
    pub person_language: Option<String>,
}

/// The project a run works for.
#[derive(Debug, Clone)]
pub struct RunProject {
    pub path: PathBuf,
}

/// A running conversation turn. The event stream always ends with exactly one `Done`.
pub struct RunHandle {
    pub events: mpsc::UnboundedReceiver<ChatEvent>,
    stop: Option<oneshot::Sender<()>>,
}

impl RunHandle {
    /// Stops the run; a `Done { ok: false, error: "Stopped" }` follows.
    pub fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }

    /// Splits off a stopper so events can be consumed on another task.
    pub fn stopper(&mut self) -> Stopper {
        Stopper(self.stop.take())
    }
}

pub struct Stopper(Option<oneshot::Sender<()>>);

impl Stopper {
    pub fn stop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

pub trait AgentAdapter: Send + Sync {
    fn id(&self) -> AgentId;
    /// Starts a run. Must be called inside a Tokio runtime.
    fn start(&self, req: RunRequest) -> Result<RunHandle, AgentError>;
}

/// Drives the real `claude` CLI in headless mode.
#[derive(Clone)]
pub struct ClaudeAdapter {
    pub bin: PathBuf,
    /// Working folder for the agent (kept apart from the person's projects).
    pub cwd: PathBuf,
    /// Private folder (Burrowser's data dir) for the per-run MCP config file, which holds the
    /// token. It is created 0600 and deleted when the run ends, so the token never sits in argv.
    pub secrets_dir: PathBuf,
    /// Folders a project run must not read: Burrowser's data dir, `~/.ssh`, `~/.aws`.
    pub deny_read: Vec<PathBuf>,
    /// Burrowser's data dir (also closed to Edit and Write in project runs).
    pub data_dir: PathBuf,
}

/// How long Claude Code waits for one answer from Burrowser's server (24 hours). The default is
/// 60 seconds, far too short for a permission card that waits for the person.
const MCP_SERVER_TIMEOUT_MS: u64 = 86_400_000;

/// The MCP config for one Claude run, plus a note when the project's `.mcp.json` was unusable.
/// Project runs also get the long server timeout and the project's own MCP servers.
fn claude_mcp_config(req: &RunRequest) -> (serde_json::Value, Option<String>) {
    let mut cfg = crate::mcp_config::mcp_config_value(&req.endpoint.url, &req.endpoint.token);
    let Some(project) = &req.project else {
        return (cfg, None);
    };
    cfg["mcpServers"][claude::SERVER]["timeout"] = MCP_SERVER_TIMEOUT_MS.into();
    crate::project_mcp::merged_config(&project.path, cfg)
}

/// A file that holds a secret for the life of one run and is removed on drop, whatever path
/// the run takes out (finished, stopped, crashed, failed to spawn).
pub struct SecretFile {
    path: PathBuf,
}

impl SecretFile {
    pub fn create(dir: &Path, prefix: &str, contents: &str) -> std::io::Result<Self> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(dir)?;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let name = format!("{prefix}-{}-{nanos}-{}.json", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
        let path = dir.join(name);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&path)?;
        let guard = Self { path };
        f.write_all(contents.as_bytes())?;
        f.sync_all()?;
        Ok(guard)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SecretFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Kills the agent and everything it started (MCP helpers, shells, browsers it spawned).
/// Unix: the child leads its own process group, so the whole group is signalled.
/// Windows: the child is assigned to a Job Object that kills its members when closed.
struct ProcessTree {
    #[cfg(unix)]
    pgid: Option<i32>,
    #[cfg(windows)]
    job: Option<win::Job>,
}

/// Process groups of the agent runs still alive, so quitting can kill them synchronously even
/// when the run tasks never get to run again (the app exits with `process::exit`). Windows
/// needs no list: the job handle closes when Burrowser exits and the job kills its members.
#[cfg(unix)]
static LIVE_GROUPS: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

/// Kills every agent process tree still running. For the quit path, after the runs were asked
/// to stop and had a bounded time to do so.
pub fn kill_all_runs() {
    #[cfg(unix)]
    for pg in std::mem::take(&mut *LIVE_GROUPS.lock().unwrap_or_else(|e| e.into_inner())) {
        // SAFETY: plain syscall; a stale group id at worst returns ESRCH.
        unsafe {
            libc::killpg(pg, libc::SIGKILL);
        }
    }
}

/// Process groups of runs still alive (tests).
#[cfg(all(test, unix))]
pub(crate) fn live_groups() -> Vec<i32> {
    LIVE_GROUPS.lock().unwrap().clone()
}

impl ProcessTree {
    fn adopt(child: &tokio::process::Child) -> Self {
        #[cfg(unix)]
        {
            let pgid = child.id().map(|p| p as i32);
            if let Some(pg) = pgid {
                LIVE_GROUPS.lock().unwrap_or_else(|e| e.into_inner()).push(pg);
            }
            Self { pgid }
        }
        #[cfg(windows)]
        {
            Self { job: child.raw_handle().and_then(win::Job::assign) }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = child;
            Self {}
        }
    }

    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pg) = self.pgid.take() {
            LIVE_GROUPS.lock().unwrap_or_else(|e| e.into_inner()).retain(|g| *g != pg);
            // SAFETY: plain syscall; a stale group id at worst returns ESRCH.
            unsafe {
                libc::killpg(pg, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            job.terminate();
        }
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct Job(HANDLE);
    // SAFETY: a job handle can be used and closed from any thread.
    unsafe impl Send for Job {}

    impl Job {
        pub fn assign(process: std::os::windows::io::RawHandle) -> Option<Self> {
            // SAFETY: documented Win32 calls with owned handles; failures return None.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if AssignProcessToJobObject(job, process as HANDLE) == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Self(job))
            }
        }

        pub fn terminate(self) {
            // SAFETY: the handle is owned; Drop closes it.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: closing the owned handle; KILL_ON_JOB_CLOSE ends any member left.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

impl AgentAdapter for ClaudeAdapter {
    fn id(&self) -> AgentId {
        AgentId::Claude
    }

    /// A run that resumes a session Claude cannot find (sessions are kept per working folder, so
    /// conversations from before projects and moved or reassigned ones) starts the same prompt
    /// again without `--resume`, and the person is told.
    fn start(&self, req: RunRequest) -> Result<RunHandle, AgentError> {
        let first = self.start_once(&req)?;
        if req.resume.is_none() {
            return Ok(first);
        }
        let again = self.clone();
        let mut fresh = req;
        fresh.resume = None;
        if let Some(p) = fresh.fresh_prompt.take() {
            fresh.prompt = p;
        }
        Ok(fresh_if_session_missing(first, move || again.start_once(&fresh)))
    }
}

pub const FRESH_START_NOTICE: &str = "Earlier context of this conversation could not be carried over, so Claude started fresh.";

fn is_missing_session(ev: &ChatEvent) -> bool {
    matches!(ev, ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains(claude::MISSING_SESSION))
}

/// Relays `first`; if it ends because its session is missing (before anything but `Init` or
/// notices), drops what it sent, says so and relays `restart` instead. Stop reaches whichever
/// run is current.
fn fresh_if_session_missing(
    first: RunHandle,
    restart: impl FnOnce() -> Result<RunHandle, AgentError> + Send + 'static,
) -> RunHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
    let RunHandle { mut events, stop } = first;
    let mut stopper = Stopper(stop);
    let mut restart = Some(restart);
    tokio::spawn(async move {
        let mut stopped = false;
        // held back until the run shows it found its session
        let mut held: Option<Vec<ChatEvent>> = Some(vec![]);
        loop {
            let ev = tokio::select! {
                ev = events.recv() => ev,
                // dropping the handle stops the run too, like a plain launch
                _ = &mut stop_rx, if !stopped => {
                    stopped = true;
                    stopper.stop();
                    continue;
                }
            };
            let Some(ev) = ev else { break };
            if let Some(h) = held.as_mut() {
                if !stopped && is_missing_session(&ev) {
                    if let Some(restart) = restart.take() {
                        held = None;
                        let _ = tx.send(ChatEvent::Notice { text: FRESH_START_NOTICE.into() });
                        match restart() {
                            Ok(next) => {
                                let RunHandle { events: e, stop } = next;
                                events = e;
                                stopper = Stopper(stop);
                                continue;
                            }
                            Err(e) => {
                                let _ = tx.send(failed(e.to_string()));
                                break;
                            }
                        }
                    }
                }
                if matches!(ev, ChatEvent::Init { .. } | ChatEvent::Notice { .. }) {
                    h.push(ev);
                    continue;
                }
                for e in held.take().into_iter().flatten() {
                    let _ = tx.send(e);
                }
            }
            if tx.send(ev).is_err() {
                break;
            }
        }
    });
    RunHandle { events: rx, stop: Some(stop_tx) }
}

impl ClaudeAdapter {
    fn start_once(&self, req: &RunRequest) -> Result<RunHandle, AgentError> {
        let spawn_err = |detail: String| AgentError::Spawn { agent: "Claude Code", detail };
        let (cfg, note) = claude_mcp_config(req);
        let secret = SecretFile::create(&self.secrets_dir, "claude-mcp", &cfg.to_string()).map_err(|e| spawn_err(e.to_string()))?;
        let mut args = claude::args(&ClaudeRun {
            identities: &req.identities,
            mcp_config: secret.path(),
            resume: req.resume.as_deref(),
            person_language: req.person_language.as_deref(),
            project: req.project.as_ref().map(|p| claude::ClaudeProject { path: &p.path, deny_read: &self.deny_read, data_dir: &self.data_dir }),
        });
        let mut secrets = vec![secret];
        // an npm install starts through claude.cmd, and cmd.exe takes 8191 characters at most
        if cfg!(windows) {
            if let Some(i) = args.iter().position(|a| a == "--settings") {
                let file = SecretFile::create(&self.secrets_dir, "claude-settings", &args[i + 1]).map_err(|e| spawn_err(e.to_string()))?;
                args[i + 1] = file.path().to_string_lossy().into_owned();
                secrets.push(file);
            }
        }
        // the project runs in its own folder; handoffs wait through the server's own timeout
        let env = if req.project.is_some() { vec![] } else { vec![("MCP_TOOL_TIMEOUT".into(), "900000".into())] };
        let handle = launch(
            Launch {
                agent: "Claude Code",
                bin: self.bin.clone(),
                args,
                // handoffs can wait up to 10 minutes for the person
                env,
                cwd: self.cwd.clone(),
                stdin: Stdin::Once(req.prompt.clone()),
                secrets,
                idle: None,
                stop_grace: STOP_GRACE,
            },
            Box::new(StreamParser::new()),
        )?;
        Ok(match note {
            Some(text) => with_notice(handle, text),
            None => handle,
        })
    }
}

/// Puts a notice in front of a run's events.
fn with_notice(mut inner: RunHandle, text: String) -> RunHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    let _ = tx.send(ChatEvent::Notice { text });
    let stop = inner.stop.take();
    tokio::spawn(async move {
        while let Some(ev) = inner.events.recv().await {
            if tx.send(ev).is_err() {
                break;
            }
        }
    });
    RunHandle { events: rx, stop }
}

/// Turns an agent's stdout lines into normalized events. Each adapter supplies one.
pub trait LineParser: Send {
    fn push_line(&mut self, line: &str) -> Vec<ChatEvent>;

    /// Called once after stdout closed and the process exited on its own (not on Stop).
    /// Agents that print a single final document, or have no final event, answer here.
    fn finish(&mut self, exit_ok: bool) -> Vec<ChatEvent> {
        let _ = exit_ok;
        vec![]
    }

    /// Lines to write to the agent's stdin after the last `push_line` (interactive protocols).
    fn outgoing(&mut self) -> Vec<String> {
        vec![]
    }

    /// Lines to send when the person presses Stop, before the process is killed.
    fn on_stop(&mut self) -> Vec<String> {
        vec![]
    }
}

impl LineParser for StreamParser {
    fn push_line(&mut self, line: &str) -> Vec<ChatEvent> {
        StreamParser::push_line(self, line)
    }
}

/// How the agent gets its input.
pub enum Stdin {
    /// Written once, then stdin is closed (the prompt).
    Once(String),
    /// Kept open: these lines first, then whatever the parser asks to send. The run ends
    /// (and the process is killed) as soon as the parser emits `Done`.
    Interactive(Vec<String>),
}

/// One agent process for one turn.
pub struct Launch {
    /// Display name for errors ("Codex").
    pub agent: &'static str,
    pub bin: PathBuf,
    pub args: Vec<String>,
    /// Extra environment for this process only (tokens go here, never in `args`).
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub stdin: Stdin,
    /// Private files that must live exactly as long as the run.
    pub secrets: Vec<SecretFile>,
    /// Kill the run when stdout stays silent this long, ending with this error.
    pub idle: Option<(Duration, String)>,
    /// How long an interactive agent gets to confirm a cancel before it is killed.
    pub stop_grace: Duration,
}

/// How long an interactive agent gets to confirm a cancel after the stop lines, before the kill.
pub const STOP_GRACE: Duration = Duration::from_secs(5);
/// Only the end of stderr is kept for error messages.
const STDERR_KEEP: usize = 64 * 1024;

/// Spawns the agent in its own process group (Job Object on Windows), feeds stdin, turns
/// stdout lines into events through `parser`, and guarantees exactly one terminal `Done`:
/// from the parser, from Stop, from the idle watchdog, or from the stderr tail on failure.
pub fn launch(l: Launch, parser: Box<dyn LineParser>) -> Result<RunHandle, AgentError> {
    let login = crate::login_path::system().map(|p| p.get());
    launch_with_login(l, parser, login.as_deref())
}

/// [`launch`] with the login-shell PATH given (`None` on Windows, where PATH is left alone).
/// The child's PATH is the binary's folder, then the login PATH, then the current PATH, so
/// `#!/usr/bin/env node` agents installed through nvm, mise or asdf can find their runtime.
pub(crate) fn launch_with_login(l: Launch, mut parser: Box<dyn LineParser>, login: Option<&[PathBuf]>) -> Result<RunHandle, AgentError> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let agent = l.agent;
    let spawn_err = |detail: String| AgentError::Spawn { agent, detail };
    let _ = std::fs::create_dir_all(&l.cwd);
    let mut cmd = tokio::process::Command::new(&l.bin);
    cmd.args(&l.args)
        .current_dir(&l.cwd)
        // some CLIs take their working folder from $PWD rather than the process
        .env("PWD", &l.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(login) = login {
        if let Some(path) = crate::login_path::child_path(&l.bin, login, &crate::login_path::process_path()) {
            cmd.env("PATH", path);
        }
    }
    for (k, v) in &l.env {
        cmd.env(k, v);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| spawn_err(e.to_string()))?;
    let mut tree = ProcessTree::adopt(&child);

    let mut stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let (tx, rx) = mpsc::unbounded_channel();
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();

    // Interactive runs keep stdin; lines to send go through this channel.
    let (in_tx, mut in_rx) = mpsc::unbounded_channel::<String>();
    let interactive = matches!(l.stdin, Stdin::Interactive(_));
    match l.stdin {
        Stdin::Once(text) => {
            tokio::spawn(async move {
                let _ = stdin.write_all(text.as_bytes()).await;
                drop(stdin);
            });
        }
        Stdin::Interactive(first) => {
            for line in first {
                let _ = in_tx.send(line);
            }
            tokio::spawn(async move {
                while let Some(mut line) = in_rx.recv().await {
                    line.push('\n');
                    if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                        break;
                    }
                }
            });
        }
    }
    let err_task = tokio::spawn(async move {
        let mut tail: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        while let Ok(n) = stderr.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&chunk[..n]);
            if tail.len() > STDERR_KEEP {
                tail.drain(..tail.len() - STDERR_KEEP);
            }
        }
        String::from_utf8_lossy(&tail).into_owned()
    });
    let secrets = l.secrets;
    let idle = l.idle;
    let stop_grace = l.stop_grace;
    tokio::spawn(async move {
        // owned by the task: dropped (files removed, tree killed) on every way out
        let _secrets = secrets;
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        let mut done = false;
        let mut stopped_early = false;
        let mut idle_out = false;
        let emit = |evs: Vec<ChatEvent>, done: &mut bool| {
            for ev in evs {
                if *done {
                    break;
                }
                *done = matches!(ev, ChatEvent::Done { .. });
                let _ = tx.send(ev);
            }
        };
        loop {
            buf.clear();
            let quiet = async {
                match &idle {
                    Some((d, _)) => tokio::time::sleep(*d).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                _ = &mut stop_rx => { stopped_early = true; break; }
                _ = quiet => { idle_out = true; break; }
                n = reader.read_until(b'\n', &mut buf) => match n {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let evs = parser.push_line(&String::from_utf8_lossy(&buf));
                        emit(evs, &mut done);
                        for line in parser.outgoing() {
                            let _ = in_tx.send(line);
                        }
                        if done && interactive {
                            break;
                        }
                    }
                }
            }
        }
        // an interactive agent asked to cancel and never confirmed it
        let mut unconfirmed = false;
        if stopped_early && interactive {
            let lines = parser.on_stop();
            if !lines.is_empty() {
                for line in lines {
                    let _ = in_tx.send(line);
                }
                let confirmed = tokio::time::timeout(stop_grace, async {
                    // drain until the agent confirms the turn ended (its own `Done`, not shown)
                    loop {
                        buf.clear();
                        match reader.read_until(b'\n', &mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let evs = parser.push_line(&String::from_utf8_lossy(&buf));
                                for line in parser.outgoing() {
                                    let _ = in_tx.send(line);
                                }
                                if evs.iter().any(|e| matches!(e, ChatEvent::Done { .. })) {
                                    return true;
                                }
                            }
                        }
                    }
                    false
                })
                .await;
                unconfirmed = !matches!(confirmed, Ok(true));
            }
        }
        if stopped_early || idle_out || (done && interactive) {
            tree.kill();
            let _ = child.kill().await;
            if !done {
                let error = if idle_out {
                    idle.map(|(_, m)| m).unwrap_or_default()
                } else if unconfirmed {
                    // only the client was killed; the agent's own service may carry on
                    format!("{agent} did not confirm the stop. It may still finish this request in the background.")
                } else {
                    "Stopped".into()
                };
                let _ = tx.send(failed(error));
            }
            return;
        }
        let pid = child.id();
        let exited = async {
            // Kill what the agent left behind while its pid is still held by the unreaped
            // zombie: once reaped, the group id could belong to an unrelated new process.
            exited_unreaped(pid).await;
            tree.kill();
            child.wait().await.ok()
        };
        let status = tokio::select! {
            _ = &mut stop_rx => { stopped_early = true; None }
            s = exited => s,
        };
        // the agent is gone; make sure nothing it started outlives it
        tree.kill();
        if stopped_early {
            let _ = child.kill().await;
            if !done {
                let _ = tx.send(stopped());
            }
            return;
        }
        let exit_ok = status.map(|s| s.success()).unwrap_or(false);
        if !done {
            let evs = parser.finish(exit_ok);
            emit(evs, &mut done);
        }
        if !done {
            let err = err_task.await.unwrap_or_default();
            let tail: String = err.trim().lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            let code = status.and_then(|s| s.code()).map(|c| format!("exit code {c}")).unwrap_or_else(|| "ended".into());
            let _ = tx.send(failed(if tail.is_empty() { format!("{agent} stopped ({code}) without an answer.") } else { tail }));
        }
    });
    Ok(RunHandle { events: rx, stop: Some(stop_tx) })
}

/// Replays a recorded stream-json session through the real parser.
pub struct MockAdapter {
    pub script: &'static str,
    pub delay: Duration,
}

impl MockAdapter {
    pub fn inbox() -> Self {
        Self { script: FIXTURE_INBOX, delay: Duration::from_millis(450) }
    }
}

impl AgentAdapter for MockAdapter {
    fn id(&self) -> AgentId {
        AgentId::Claude
    }

    fn start(&self, _req: RunRequest) -> Result<RunHandle, AgentError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let script = self.script;
        let delay = self.delay;
        tokio::spawn(async move {
            let mut parser = StreamParser::new();
            for line in script.lines() {
                for ev in parser.push_line(line) {
                    if tx.send(ev).is_err() {
                        return;
                    }
                }
                tokio::select! {
                    _ = &mut stop_rx => {
                        let _ = tx.send(stopped());
                        return;
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
            }
        });
        Ok(RunHandle { events: rx, stop: Some(stop_tx) })
    }
}

fn stopped() -> ChatEvent {
    failed("Stopped".into())
}

/// Waits until the process has exited without reaping it (`waitid` with `WNOWAIT`), so its
/// pid, and with it the process group id, cannot be reused yet.
async fn exited_unreaped(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        let _ = tokio::task::spawn_blocking(move || loop {
            // SAFETY: waitid writes only into the zeroed siginfo it is given.
            let rc = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT)
            };
            if rc == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        })
        .await;
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// A short tag unique to this process run, for agents whose item ids restart every turn.
pub fn run_tag() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}-{}", nanos & 0xffff_ffff_ffff, SEQ.fetch_add(1, Ordering::Relaxed))
}

/// A terminal failure with only an error message.
pub fn failed(error: String) -> ChatEvent {
    ChatEvent::Done { ok: false, result: None, error: Some(error), cost_usd: None, duration_ms: None, session_id: None }
}

/// Helpers shared by the adapters' process tests.
#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    pub fn req() -> RunRequest {
        RunRequest { prompt: "Check my inbox".into(), identities: vec!["Work".into()], endpoint: McpEndpoint::local(47800, "t0k"), resume: None, project: None, fresh_prompt: None, person_language: None }
    }

    #[cfg(unix)]
    pub async fn collect(mut h: RunHandle) -> Vec<ChatEvent> {
        let mut out = vec![];
        while let Some(e) = h.events.recv().await {
            out.push(e);
        }
        out
    }

    #[cfg(unix)]
    pub fn fake_bin(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> RunRequest {
        RunRequest {
            prompt: "Check my inbox".into(),
            identities: vec!["Work".into()],
            endpoint: McpEndpoint::local(47800, "t0k"),
            resume: None,
            project: None,
            fresh_prompt: None,
            person_language: None,
        }
    }

    async fn collect(mut h: RunHandle) -> Vec<ChatEvent> {
        let mut out = vec![];
        while let Some(e) = h.events.recv().await {
            out.push(e);
        }
        out
    }

    #[tokio::test]
    async fn mock_replays_the_fixture_and_ends_with_done() {
        let m = MockAdapter { script: FIXTURE_INBOX, delay: Duration::from_millis(1) };
        let ev = collect(m.start(req()).unwrap()).await;
        assert!(matches!(ev[0], ChatEvent::Init { .. }));
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, .. }));
        assert_eq!(ev.iter().filter(|e| matches!(e, ChatEvent::Done { .. })).count(), 1);
    }

    #[tokio::test]
    async fn mock_can_be_stopped() {
        let m = MockAdapter { script: FIXTURE_INBOX, delay: Duration::from_millis(50) };
        let mut h = m.start(req()).unwrap();
        let first = h.events.recv().await.unwrap();
        assert!(matches!(first, ChatEvent::Init { .. }));
        h.stop();
        let rest = collect(h).await;
        assert_eq!(rest.last().unwrap(), &ChatEvent::Done { ok: false, result: None, error: Some("Stopped".into()), cost_usd: None, duration_ms: None, session_id: None });
    }

    #[cfg(unix)]
    fn fake_claude(dir: &std::path::Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("claude");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_gets_the_prompt_on_stdin_and_streams_events() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("f.jsonl");
        std::fs::write(&fixture, FIXTURE_INBOX).unwrap();
        let seen = dir.path().join("seen");
        let bin = fake_claude(
            dir.path(),
            &format!(
                "cat > '{s}.stdin'; printf '%s\\n' \"$@\" > '{s}.args'; c=''; while [ $# -gt 0 ]; do [ \"$1\" = --mcp-config ] && c=\"$2\"; shift; done; cat \"$c\" > '{s}.cfg'; stat -f %Lp \"$c\" > '{s}.mode' 2>/dev/null || stat -c %a \"$c\" > '{s}.mode'; echo \"$MCP_TOOL_TIMEOUT\" > '{s}.env'; pwd > '{s}.cwd'; cat '{f}'",
                s = seen.display(),
                f = fixture.display()
            ),
        );
        let cwd = dir.path().join("work");
        let a = ClaudeAdapter { bin, cwd: cwd.clone(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let ev = collect(a.start(req()).unwrap()).await;
        assert_eq!(ev.len(), 15);
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, .. }));
        let read = |ext: &str| std::fs::read_to_string(format!("{}.{ext}", seen.display())).unwrap();
        assert_eq!(read("stdin"), "Check my inbox");
        let args: Vec<String> = read("args").lines().map(str::to_string).collect();
        assert!(args.iter().any(|l| l == "--strict-mcp-config"));
        assert!(!args.iter().any(|l| l.contains("t0k")), "token must not be in argv");
        let cfg = read("cfg");
        assert!(cfg.contains("Bearer t0k"));
        assert_eq!(read("mode").trim(), "600");
        // removed once the run ended
        assert_eq!(std::fs::read_dir(dir.path().join("secrets")).unwrap().count(), 0);
        assert_eq!(read("env").trim(), "900000");
        assert_eq!(std::fs::canonicalize(read("cwd").trim()).unwrap(), std::fs::canonicalize(&cwd).unwrap());
    }

    #[test]
    fn burrowser_server_waits_a_day_for_answers() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = req();
        r.project = Some(RunProject { path: dir.path().to_path_buf() });
        let (cfg, note) = claude_mcp_config(&r);
        assert_eq!(note, None);
        assert_eq!(cfg["mcpServers"]["burrowser"]["timeout"], 86_400_000u64);
        // outside projects the config is the plain one
        let (plain, _) = claude_mcp_config(&req());
        assert!(plain["mcpServers"]["burrowser"].get("timeout").is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_project_run_merges_the_project_servers_and_reports_a_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("我的 项目");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join(".mcp.json"), "{oops").unwrap();
        let seen = dir.path().join("seen");
        let bin = fake_claude(dir.path(), &format!("cat >/dev/null; printf '%s\n' \"$@\" > '{s}.args'; echo '{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"ok\"}}'", s = seen.display()));
        let a = ClaudeAdapter { bin, cwd: project.clone(), secrets_dir: dir.path().join("secrets"), deny_read: vec![dir.path().join("data")], data_dir: dir.path().join("data") };
        let mut r = req();
        r.project = Some(RunProject { path: project });
        let ev = collect(a.start(r).unwrap()).await;
        assert!(matches!(&ev[0], ChatEvent::Notice { text } if text.contains(".mcp.json")), "{ev:?}");
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, .. }));
        let args = std::fs::read_to_string(format!("{}.args", seen.display())).unwrap();
        assert!(args.contains("--permission-prompt-tool") && args.contains("acceptEdits"));
        assert!(!args.contains("t0k"), "token must not be in argv");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_exiting_without_a_result_reports_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_claude(dir.path(), "cat >/dev/null; echo 'Invalid API key' >&2; exit 1");
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let ev = collect(a.start(req()).unwrap()).await;
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("Invalid API key")));
    }

    // What claude 2.x prints for `--resume` of a session it cannot find (measured): a result with
    // `errors`, the same text on stderr, exit 1. Sessions are kept per working folder, so this hits
    // conversations from before projects and moved or reassigned ones.
    #[cfg(unix)]
    const MISSING_SESSION: &str = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0,"session_id":"old-1","errors":["No conversation found with session ID: old-1"],"startup_failure_reason":"resume_target_not_found"}"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_resume_of_a_missing_session_starts_fresh_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let bin = fake_claude(
            dir.path(),
            &format!(
                "p=$(cat); echo \"$p|$*\" >> '{l}'; case \"$*\" in *--resume*) echo '{m}'; echo 'No conversation found with session ID: old-1' >&2; exit 1;; esac; echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"new-2\"}}'; echo '{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"ok\",\"session_id\":\"new-2\"}}'",
                l = log.display(),
                m = MISSING_SESSION
            ),
        );
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let mut r = req();
        r.resume = Some("old-1".into());
        let ev = collect(a.start(r).unwrap()).await;
        assert_eq!(
            ev[0],
            ChatEvent::Notice { text: "Earlier context of this conversation could not be carried over, so Claude started fresh.".into() }
        );
        assert!(matches!(&ev[1], ChatEvent::Init { session_id: Some(s), .. } if s == "new-2"), "{ev:?}");
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, session_id: Some(s), .. } if s == "new-2"), "{ev:?}");
        assert_eq!(ev.iter().filter(|e| matches!(e, ChatEvent::Done { .. })).count(), 1);
        let runs: Vec<String> = std::fs::read_to_string(&log).unwrap().lines().map(str::to_string).collect();
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert!(runs[0].starts_with("Check my inbox|") && runs[0].contains("--resume old-1"));
        assert!(runs[1].starts_with("Check my inbox|") && !runs[1].contains("--resume"), "{runs:?}");
    }

    // A task continuation asks to "go on"; a fresh session gets the whole task instead.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_fresh_start_uses_the_fresh_prompt_when_one_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        // only the startup failure reason names it: the fallback must not depend on the wording
        let reworded = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"old-1","errors":["Session old-1 is gone"],"startup_failure_reason":"resume_target_not_found"}"#;
        let bin = fake_claude(
            dir.path(),
            &format!(
                "p=$(cat); echo \"$p\" >> '{l}'; case \"$*\" in *--resume*) echo '{m}'; exit 1;; esac; echo '{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"ok\"}}'",
                l = log.display(),
                m = reworded
            ),
        );
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let mut r = req();
        r.prompt = "Go on where you stopped.".into();
        r.fresh_prompt = Some("You run a task.\n\nCheck my inbox".into());
        r.resume = Some("old-1".into());
        let ev = collect(a.start(r).unwrap()).await;
        assert!(matches!(&ev[0], ChatEvent::Notice { text } if text == FRESH_START_NOTICE), "{ev:?}");
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, .. }), "{ev:?}");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "Go on where you stopped.\nYou run a task.\n\nCheck my inbox\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn other_failures_of_a_resumed_run_are_not_retried() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let bin = fake_claude(dir.path(), &format!("cat >/dev/null; echo run >> '{}'; echo 'Invalid API key' >&2; exit 1", log.display()));
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let mut r = req();
        r.resume = Some("old-1".into());
        let ev = collect(a.start(r).unwrap()).await;
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert!(matches!(&ev[0], ChatEvent::Done { ok: false, error: Some(e), .. } if e.contains("Invalid API key")));
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_resumed_run_can_be_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_claude(dir.path(), "cat >/dev/null; echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"old-1\"}'; sleep 30");
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let mut r = req();
        r.resume = Some("old-1".into());
        let mut h = a.start(r).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.stop();
        let ev = tokio::time::timeout(Duration::from_secs(5), collect(h)).await.unwrap();
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: false, error: Some(e), .. } if e == "Stopped"), "{ev:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_can_be_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_claude(dir.path(), "cat >/dev/null; sleep 30");
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let mut h = a.start(req()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.stop();
        let ev = tokio::time::timeout(Duration::from_secs(5), collect(h)).await.unwrap();
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: false, error: Some(e), .. } if e == "Stopped"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn invalid_utf8_on_stdout_does_not_end_the_stream() {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake_claude(
            dir.path(),
            r#"cat >/dev/null
printf '{"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"caf\351 ok"}]}}\n'
printf '{"type":"result","subtype":"success","is_error":false,"result":"done"}\n'"#,
        );
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let ev = collect(a.start(req()).unwrap()).await;
        assert!(matches!(&ev[0], ChatEvent::Text { text, .. } if text.starts_with("caf") && text.ends_with(" ok")));
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { ok: true, .. }));
    }

    #[cfg(unix)]
    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks for existence
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_kills_the_whole_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("grandchild.pid");
        let bin = fake_claude(dir.path(), &format!("cat >/dev/null; sleep 60 & echo $! > '{}'; wait", pidfile.display()));
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let mut h = a.start(req()).unwrap();
        let mut pid = None;
        // generous: macOS can hold a freshly written script for seconds before it runs
        // (its launch checks), more so when many tests spawn at once
        for _ in 0..1000 {
            if let Ok(s) = std::fs::read_to_string(&pidfile) {
                if let Ok(p) = s.trim().parse::<i32>() {
                    pid = Some(p);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pid = pid.expect("grandchild started");
        assert!(alive(pid));
        h.stop();
        let ev = tokio::time::timeout(Duration::from_secs(5), collect(h)).await.unwrap();
        assert!(matches!(ev.last().unwrap(), ChatEvent::Done { error: Some(e), .. } if e == "Stopped"));
        let mut gone = false;
        for _ in 0..50 {
            if !alive(pid) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone, "grandchild {pid} survived stop");
        assert_eq!(std::fs::read_dir(dir.path().join("secrets")).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_runs_are_registered_until_they_end() {
        let dir = tempfile::tempdir().unwrap();
        // no stdin read: a fake that waits for EOF can be held up by a pipe end another
        // test's child inherited during a concurrent spawn
        let bin = fake_claude(dir.path(), "echo $$ > pid; exec sleep 30");
        let a = ClaudeAdapter { bin, cwd: dir.path().to_path_buf(), secrets_dir: dir.path().join("secrets"), deny_read: vec![], data_dir: PathBuf::new() };
        let mut h = a.start(req()).unwrap();
        let pidfile = dir.path().join("pid");
        let mut pid = None;
        // generous: macOS can hold a freshly written script for seconds before it runs
        // (its launch checks), more so when many tests spawn at once
        for _ in 0..1000 {
            if let Some(p) = std::fs::read_to_string(&pidfile).ok().and_then(|s| s.trim().parse::<i32>().ok()) {
                pid = Some(p);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pid = pid.expect("started");
        // the child leads its own group, so its pid is the group id quitting would kill
        assert!(live_groups().contains(&pid));
        h.stop();
        let _ = tokio::time::timeout(Duration::from_secs(5), collect(h)).await.unwrap();
        assert!(!live_groups().contains(&pid));
    }

    #[cfg(unix)]
    struct Capture(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    #[cfg(unix)]
    impl LineParser for Capture {
        fn push_line(&mut self, line: &str) -> Vec<ChatEvent> {
            self.0.lock().unwrap().push(line.to_string());
            vec![]
        }
    }

    #[cfg(unix)]
    fn launch_of(bin: PathBuf, cwd: &Path) -> Launch {
        Launch {
            agent: "Test",
            bin,
            args: vec![],
            env: vec![],
            cwd: cwd.into(),
            stdin: Stdin::Once(String::new()),
            secrets: vec![],
            idle: None,
            stop_grace: STOP_GRACE,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_env_node_script_starts_when_only_the_login_path_has_node() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let node_dir = tmp.path().join("nvm-bin");
        let agent_dir = tmp.path().join("agent-bin");
        std::fs::create_dir_all(&node_dir).unwrap();
        std::fs::create_dir_all(&agent_dir).unwrap();
        // the "node" only the login PATH knows about
        tests_support::fake_bin(&node_dir, "node", "echo node-from-login-path");
        let script = agent_dir.join("agent");
        std::fs::write(&script, "#!/usr/bin/env node\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let login = vec![node_dir.clone()];
        let h = launch_with_login(launch_of(script, tmp.path()), Box::new(Capture(seen.clone())), Some(&login)).unwrap();
        tests_support::collect(h).await;
        assert_eq!(seen.lock().unwrap().iter().map(|l| l.trim()).collect::<Vec<_>>(), ["node-from-login-path"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_binary_folder_is_on_the_childs_path() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tests_support::fake_bin(tmp.path(), "agent", "echo \"$PATH\"");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let h = launch_with_login(launch_of(bin, tmp.path()), Box::new(Capture(seen.clone())), Some(&[PathBuf::from("/login/bin")])).unwrap();
        tests_support::collect(h).await;
        let path = seen.lock().unwrap()[0].clone();
        let parts: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(parts[0], tmp.path());
        assert_eq!(parts[1], PathBuf::from("/login/bin"));
    }

    #[tokio::test]
    async fn a_missing_binary_is_a_spawn_error() {
        let tmp = tempfile::tempdir().unwrap();
        let a = ClaudeAdapter { bin: PathBuf::from("/nonexistent/claude"), cwd: tmp.path().into(), secrets_dir: tmp.path().join("s"), deny_read: vec![], data_dir: PathBuf::new() };
        assert!(matches!(a.start(req()), Err(AgentError::Spawn { .. })));
        // the config file holding the token was removed again
        assert_eq!(std::fs::read_dir(tmp.path().join("s")).unwrap().count(), 0);
    }
}

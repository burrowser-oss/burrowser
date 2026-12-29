//! Starts the fingerprint kernel and waits until its CDP endpoint answers.
//!
//! Kernel conventions (from the kernel's own documentation):
//! - Burrowser controls the kernel over `--remote-debugging-pipe` (fd 3: commands to the
//!   browser, fd 4: its replies, NUL-delimited JSON). No TCP debugging port is opened, so other
//!   local programs cannot attach; external access is only through the MCP server. Readiness is
//!   the first `Browser.getVersion` answer on the pipe.
//! - Windows (fallback, not yet the pipe): Chromium's pipe there uses inherited handles, which
//!   is not wired up yet. It launches with `--remote-debugging-port=0` and reads the chosen port
//!   and browser path from `<user-data-dir>/DevToolsActivePort`, then connects the WebSocket;
//!   that port is reachable by any local process while the browser runs.
//! - the license token is passed as `--fp-license=<token>`: the kernel reads it only from that
//!   switch, so it is visible in the process list to the same
//!   user. Tokens are short-lived (the license server issues them for one engine run);
//! - license problems exit early with an `fp-license:` line on stderr, so the
//!   last 4 KB of stderr are kept to explain failures;
//! - a crash before CDP is ready is retried (up to 2 more attempts), license rejection,
//!   the concurrency limit and a startup timeout are not;
//! - proxy credentials ride inline in `--proxy-server=scheme://user:pass@host:port`: the
//!   kernel reads them only from that switch (no file, environment variable or fp-config
//!   field), so like the license they are visible in the process list to local users.
//!   Burrowser keeps them out of everything it reports: the stderr tail
//!   and the errors built from it have the password replaced, and `LaunchSpec`'s Debug hides it;
//! - on macOS no `-AppleLanguages` pair is passed: the kernel (158 and later) takes the
//!   app locale from fp-config `navigator.language`, so the pair would only add a stray tab.
use std::future::Future;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};

use crate::cdp::CdpConnection;
use crate::error::{CoreError, Result};

pub const STDERR_TAIL_BYTES: usize = 4096;
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a browser left running may take to exit once asked.
const LEFT_RUNNING_EXIT: Duration = Duration::from_secs(10);
pub const STARTUP_RETRIES: u32 = 2;
const POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub struct LaunchSpec {
    pub kernel: PathBuf,
    pub user_data_dir: PathBuf,
    pub fp_config: PathBuf,
    pub license: String,
    pub extra_args: Vec<String>,
    /// `--proxy-server` value, e.g. "socks5://10.0.0.2:1080" or, with credentials,
    /// "http://user:pass@10.0.0.2:3128".
    pub proxy_server: Option<String>,
    /// First page; about:blank when None.
    pub start_url: Option<String>,
    /// The profile's `passkeys.json`, passed as `--fp-webauthn-store`. The switch turns the
    /// engine's passkey support on, so it is set even while the file does not exist yet.
    pub webauthn_store: Option<PathBuf>,
}

impl LaunchSpec {
    /// The proxy password inside `proxy_server`, split the way the kernel splits it (userinfo
    /// before the last '@', password after the first ':').
    pub fn proxy_password(&self) -> Option<&str> {
        let p = self.proxy_server.as_deref()?;
        let rest = p.split_once("://").map_or(p, |(_, r)| r);
        let (userinfo, _) = rest.rsplit_once('@')?;
        userinfo.split_once(':').map(|(_, pw)| pw).filter(|pw| !pw.is_empty())
    }
}

/// Without the license token and the proxy password.
impl std::fmt::Debug for LaunchSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let proxy = self.proxy_server.as_deref().map(|p| redact(p, self.proxy_password()));
        f.debug_struct("LaunchSpec")
            .field("kernel", &self.kernel)
            .field("user_data_dir", &self.user_data_dir)
            .field("fp_config", &self.fp_config)
            .field("extra_args", &self.extra_args)
            .field("proxy_server", &proxy)
            .field("start_url", &self.start_url)
            .finish_non_exhaustive()
    }
}

/// `text` with every occurrence of `secret` replaced by `***`.
pub fn redact(text: &str, secret: Option<&str>) -> String {
    match secret.filter(|s| !s.is_empty()) {
        Some(s) => text.replace(s, "***"),
        None => text.to_string(),
    }
}

/// How Burrowser talks to the kernel's DevTools endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugTransport {
    /// `--remote-debugging-pipe` on fds 3 and 4 (posix).
    Pipe,
    /// `--remote-debugging-port=0` plus `DevToolsActivePort` (Windows fallback).
    PortFile,
}

impl DebugTransport {
    pub fn native() -> Self {
        if cfg!(unix) {
            DebugTransport::Pipe
        } else {
            DebugTransport::PortFile
        }
    }
}

pub fn build_args(spec: &LaunchSpec, transport: DebugTransport) -> Vec<String> {
    let mut a = vec![
        format!("--user-data-dir={}", spec.user_data_dir.display()),
        format!("--fp-config={}", spec.fp_config.display()),
        format!("--fp-license={}", spec.license),
        match transport {
            DebugTransport::Pipe => "--remote-debugging-pipe".into(),
            DebugTransport::PortFile => "--remote-debugging-port=0".into(),
        },
        "--fp-no-activate".into(),
        "--fp-product-name=Burrowser".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // a profile whose last exit was not recorded as clean would ask to restore its pages
        "--hide-crash-restore-bubble".into(),
    ];
    if let Some(p) = &spec.proxy_server {
        a.push(format!("--proxy-server={p}"));
    }
    if let Some(p) = &spec.webauthn_store {
        a.push(format!("--fp-webauthn-store={}", p.display()));
    }
    a.extend(spec.extra_args.iter().cloned());
    a.push(spec.start_url.clone().unwrap_or_else(|| "about:blank".into()));
    a
}

/// Parses `DevToolsActivePort`: the port on the first line, the browser target path on the
/// second. Returns the browser WebSocket URL.
pub fn parse_devtools_active_port(text: &str) -> Option<String> {
    let mut lines = text.lines();
    let port: u16 = lines.next()?.trim().parse().ok().filter(|p| *p > 0)?;
    let path = lines.next()?.trim();
    if !path.starts_with('/') {
        return None;
    }
    Some(format!("ws://127.0.0.1:{port}{path}"))
}

/// The last bytes a process wrote to stderr.
#[derive(Default, Clone)]
pub struct StderrTail {
    buf: Vec<u8>,
    /// Replaced by `***` in `text` (the proxy password, should the kernel print its switches).
    secret: Option<String>,
}

impl StderrTail {
    pub fn redacting(secret: Option<String>) -> Self {
        StderrTail { buf: Vec::new(), secret }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        if self.buf.len() > STDERR_TAIL_BYTES {
            let cut = self.buf.len() - STDERR_TAIL_BYTES;
            self.buf.drain(..cut);
        }
    }

    pub fn text(&self) -> String {
        redact(&String::from_utf8_lossy(&self.buf), self.secret.as_deref())
    }
}

/// Why a kernel that exited before CDP was ready failed, from its stderr (the kernel's license messages).
pub fn classify_exit(stderr: &str) -> CoreError {
    let line = |needle: &str| {
        // without what the engine's log puts in front (process ids, time, source file)
        let text = |l: &str| l.split_once("fp-license:").map_or(l, |(_, t)| t).trim().to_string();
        stderr.lines().find(|l| l.contains(needle)).map(text).unwrap_or_default()
    };
    if stderr.contains("concurrent instance limit") {
        CoreError::ConcurrencyLimit(line("concurrent instance limit"))
    } else if stderr.contains("fp-license:") {
        CoreError::LicenseRejected(line("fp-license:"))
    } else {
        let tail: String = stderr.chars().rev().take(500).collect::<Vec<_>>().into_iter().rev().collect();
        CoreError::StartupCrash(tail.trim().to_string())
    }
}

/// Runs `attempt` once and again (up to `retries` times) only after a startup crash.
pub async fn launch_with_retry<T, F, Fut>(retries: u32, mut attempt: F) -> Result<T>
where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut n = 0;
    loop {
        match attempt(n).await {
            Err(CoreError::StartupCrash(_)) if n < retries => n += 1,
            r => return r,
        }
    }
}

/// Closes a browser that still runs on `user_data_dir` although the app that started it is gone
/// (a crash or a kill). Without the debugging pipe nothing ends it then: it would keep the
/// profile locked and count as an open browser. Asked to close, it saves its sign-ins.
/// Call it before this app starts any browser. True when one was closed.
pub async fn close_left_running(user_data_dir: &std::path::Path) -> bool {
    let port_file = user_data_dir.join("DevToolsActivePort");
    let Some(ws) = tokio::fs::read_to_string(&port_file).await.ok().as_deref().and_then(parse_devtools_active_port) else {
        return false;
    };
    let closed = ask_to_close(&ws).await;
    if closed {
        // Windows removes this file with the process that holds the profile.
        let held = user_data_dir.join("lockfile");
        let deadline = tokio::time::Instant::now() + LEFT_RUNNING_EXIT;
        while held.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
    let _ = tokio::fs::remove_file(&port_file).await;
    closed
}

async fn ask_to_close(ws: &str) -> bool {
    // A port nobody listens on takes seconds to be refused on Windows: look briefly first.
    let addr = ws.trim_start_matches("ws://").split('/').next().unwrap_or_default().to_string();
    let quick = Duration::from_millis(500);
    if !matches!(tokio::time::timeout(quick, tokio::net::TcpStream::connect(addr)).await, Ok(Ok(_))) {
        return false;
    }
    // Another program may have the port by now: it does not answer to the browser's own path.
    let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(2), CdpConnection::connect(ws)).await else {
        return false;
    };
    let r = conn.call_timeout("Browser.close", serde_json::json!({}), None, Duration::from_secs(3)).await;
    conn.close();
    r.is_ok()
}

/// Waits for `<dir>/DevToolsActivePort` to name the browser endpoint. `exited` is checked
/// between polls: a dead process ends the wait as a startup crash.
pub async fn poll_devtools_active_port(
    dir: &std::path::Path,
    timeout: Duration,
    exited: impl Fn() -> bool,
) -> Result<String> {
    let file = dir.join("DevToolsActivePort");
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if exited() {
            return Err(CoreError::StartupCrash("process exited before CDP was ready".into()));
        }
        if let Some(ws) = tokio::fs::read_to_string(&file).await.ok().as_deref().and_then(parse_devtools_active_port) {
            return Ok(ws);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(CoreError::StartupTimeout(format!("no DevToolsActivePort after {} s", timeout.as_secs())));
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// A running kernel. Dropping it does not kill the process; call `kill` or `close`.
pub struct KernelProcess {
    pub pid: Option<u32>,
    /// The browser-level CDP connection (pipe, or WebSocket on Windows).
    pub conn: Arc<CdpConnection>,
    alive: Arc<AtomicBool>,
    exited: watch::Receiver<bool>,
    kill_tx: mpsc::Sender<()>,
    stderr: Arc<Mutex<StderrTail>>,
    status: Arc<Mutex<Option<bool>>>,
}

impl KernelProcess {
    /// `None` while running; `Some(true)` after a normal exit (status 0, for example the person
    /// quit the browser); `Some(false)` after a crash, a non-zero status or a kill.
    pub fn exited_cleanly(&self) -> Option<bool> {
        *self.status.lock().unwrap()
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Resolves when the process has exited.
    pub fn exit_signal(&self) -> watch::Receiver<bool> {
        self.exited.clone()
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr.lock().unwrap().text()
    }

    /// Waits up to `grace` for the process to exit by itself, then kills it.
    pub async fn wait_or_kill(&self, grace: Duration) {
        let mut rx = self.exited.clone();
        if tokio::time::timeout(grace, rx.wait_for(|e| *e)).await.is_err() {
            self.kill().await;
        }
    }

    pub async fn kill(&self) {
        let _ = self.kill_tx.send(()).await;
        let mut rx = self.exited.clone();
        let _ = tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|e| *e)).await;
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn clear_singleton_locks(dir: &std::path::Path) -> Result<()> {
    linux_locks::clear(dir)
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn clear_singleton_locks(_dir: &std::path::Path) -> Result<()> {
    Ok(())
}

struct Spawned {
    pid: Option<u32>,
    alive: Arc<AtomicBool>,
    exited: watch::Receiver<bool>,
    kill_tx: mpsc::Sender<()>,
    stderr: Arc<Mutex<StderrTail>>,
    status: Arc<Mutex<Option<bool>>>,
}

impl Spawned {
    fn into_process(self, conn: Arc<CdpConnection>) -> KernelProcess {
        KernelProcess {
            pid: self.pid,
            conn,
            alive: self.alive,
            exited: self.exited,
            kill_tx: self.kill_tx,
            stderr: self.stderr,
            status: self.status,
        }
    }

    async fn kill(&self) {
        let _ = self.kill_tx.send(()).await;
        let mut rx = self.exited.clone();
        let _ = tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|e| *e)).await;
    }

    /// The startup error for a kernel that went away before CDP was ready.
    async fn startup_failure(&self) -> CoreError {
        let mut rx = self.exited.clone();
        let _ = tokio::time::timeout(Duration::from_secs(2), rx.wait_for(|e| *e)).await;
        // Let the stderr reader drain before classifying.
        tokio::time::sleep(Duration::from_millis(100)).await;
        classify_exit(&self.stderr.lock().unwrap().text())
    }
}

fn watch_child(mut child: Child, secret: Option<&str>) -> Spawned {
    let pid = child.id();
    let stderr = Arc::new(Mutex::new(StderrTail::redacting(secret.map(str::to_string))));
    if let Some(mut err) = child.stderr.take() {
        let tail = stderr.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = err.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                tail.lock().unwrap().push(&buf[..n]);
            }
        });
    }
    let alive = Arc::new(AtomicBool::new(true));
    let (exit_tx, exit_rx) = watch::channel(false);
    let (kill_tx, mut kill_rx) = mpsc::channel::<()>(1);
    let watch_alive = alive.clone();
    let status = Arc::new(Mutex::new(None));
    let watch_status = status.clone();
    tokio::spawn(async move {
        let st = tokio::select! {
            st = child.wait() => st,
            _ = kill_rx.recv() => {
                let _ = child.start_kill();
                child.wait().await
            }
        };
        *watch_status.lock().unwrap() = Some(st.map(|s| s.success()).unwrap_or(false));
        watch_alive.store(false, Ordering::SeqCst);
        let _ = exit_tx.send(true);
    });
    Spawned { pid, alive, exited: exit_rx, kill_tx, stderr, status }
}

fn command(spec: &LaunchSpec, transport: DebugTransport) -> Command {
    let mut cmd = Command::new(&spec.kernel);
    cmd.args(build_args(spec, transport))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

fn prepare(spec: &LaunchSpec) -> Result<()> {
    if !spec.kernel.exists() {
        return Err(CoreError::KernelNotFound(spec.kernel.display().to_string()));
    }
    std::fs::create_dir_all(&spec.user_data_dir)?;
    clear_singleton_locks(&spec.user_data_dir)
}

/// One launch attempt over the debugging pipe.
#[cfg(unix)]
pub async fn launch_once(spec: &LaunchSpec) -> Result<KernelProcess> {
    prepare(spec)?;
    let (child, pipes) = {
        // Held from pipe creation to spawn so that a concurrent launch cannot inherit these
        // pipe ends (on macOS they are not close-on-exec for an instant, see pipe_fds).
        let _one = pipe_fds::LAUNCH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let pipes = pipe_fds::ChildPipes::new()?;
        let mut cmd = command(spec, DebugTransport::Pipe);
        pipes.install(&mut cmd);
        (cmd.spawn()?, pipes)
    };
    let (reader, writer) = pipes.into_parent_ends()?;
    let sp = watch_child(child, spec.proxy_password());
    let conn = CdpConnection::from_pipe(reader, writer);

    let mut exited = sp.exited.clone();
    let ready = conn.call_timeout("Browser.getVersion", serde_json::json!({}), None, STARTUP_TIMEOUT);
    let r = tokio::select! {
        r = ready => r,
        _ = exited.wait_for(|e| *e) => Err(CoreError::StartupCrash("process exited before CDP was ready".into())),
    };
    match r {
        Ok(_) => Ok(sp.into_process(conn)),
        Err(CoreError::Timeout(_)) => {
            sp.kill().await;
            Err(CoreError::StartupTimeout(format!("no CDP answer after {} s", STARTUP_TIMEOUT.as_secs())))
        }
        // The pipe closed or the process exited: explain it from stderr.
        Err(_) => {
            let e = sp.startup_failure().await;
            sp.kill().await;
            Err(e)
        }
    }
}

/// One launch attempt over `DevToolsActivePort` (Windows fallback, see the module docs).
#[cfg(not(unix))]
pub async fn launch_once(spec: &LaunchSpec) -> Result<KernelProcess> {
    prepare(spec)?;
    let port_file = spec.user_data_dir.join("DevToolsActivePort");
    match std::fs::remove_file(&port_file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let child = command(spec, DebugTransport::PortFile).spawn()?;
    let sp = watch_child(child, spec.proxy_password());
    let alive = sp.alive.clone();
    let ws = poll_devtools_active_port(&spec.user_data_dir, STARTUP_TIMEOUT, move || !alive.load(Ordering::SeqCst)).await;
    let ws = match ws {
        Ok(ws) => ws,
        Err(CoreError::StartupCrash(_)) => {
            let e = sp.startup_failure().await;
            return Err(e);
        }
        Err(e) => {
            sp.kill().await;
            return Err(e);
        }
    };
    match CdpConnection::connect(&ws).await {
        Ok(conn) => Ok(sp.into_process(conn)),
        Err(e) => {
            sp.kill().await;
            Err(e)
        }
    }
}

/// Launches with the startup-crash retry rule.
pub async fn launch(spec: &LaunchSpec) -> Result<KernelProcess> {
    launch_with_retry(STARTUP_RETRIES, |_| launch_once(spec)).await
}

#[cfg(unix)]
mod pipe_fds {
    //! The fd pair for `--remote-debugging-pipe`: the child reads commands on fd 3 and writes
    //! replies to fd 4.
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

    use tokio::net::unix::pipe;
    use tokio::process::Command;

    pub struct ChildPipes {
        /// Child fd 3 (read end of the command pipe).
        child_in: OwnedFd,
        /// Child fd 4 (write end of the reply pipe).
        child_out: OwnedFd,
        parent_write: OwnedFd,
        parent_read: OwnedFd,
    }

    /// Serializes our own launches (see `launch_once`).
    pub static LAUNCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// pipe2(O_CLOEXEC) where it exists, so the fds are never inheritable.
    #[cfg(not(target_os = "macos"))]
    fn cloexec_pipe(fds: &mut [RawFd; 2]) -> io::Result<()> {
        // SAFETY: `fds` has room for the two descriptors pipe2() writes.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// macOS has no pipe2: pipe() then FD_CLOEXEC right away. A fork in another thread could
    /// slip in between; our own launches are serialized by LAUNCH_LOCK.
    #[cfg(target_os = "macos")]
    fn cloexec_pipe(fds: &mut [RawFd; 2]) -> io::Result<()> {
        // SAFETY: `fds` has room for the two descriptors pipe() writes.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        for fd in *fds {
            // SAFETY: fd was just returned by pipe() and is open.
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
                let e = io::Error::last_os_error();
                // SAFETY: closing the fds we own after a failure.
                unsafe {
                    libc::close(fds[0]);
                    libc::close(fds[1]);
                }
                return Err(e);
            }
        }
        Ok(())
    }

    /// A pipe whose fds are close-on-exec and numbered 10 or higher, so that `dup2` onto 3 and 4
    /// in the child can never clobber one of them.
    fn high_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
        let mut fds: [RawFd; 2] = [-1, -1];
        cloexec_pipe(&mut fds)?;
        // SAFETY: the pipe was created, so both fds are open and owned by us from here on.
        let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        Ok((raise(&r)?, raise(&w)?))
    }

    fn raise(fd: &OwnedFd) -> io::Result<OwnedFd> {
        // SAFETY: F_DUPFD_CLOEXEC on an open fd returns a new fd we own, or -1.
        let n = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `n` is a fresh descriptor owned by nobody else.
        Ok(unsafe { OwnedFd::from_raw_fd(n) })
    }

    impl ChildPipes {
        pub fn new() -> io::Result<ChildPipes> {
            let (child_in, parent_write) = high_pipe()?;
            let (parent_read, child_out) = high_pipe()?;
            Ok(ChildPipes { child_in, child_out, parent_write, parent_read })
        }

        /// Makes the child see the pipe ends as fds 3 and 4.
        pub fn install(&self, cmd: &mut Command) {
            let (i, o) = (self.child_in.as_raw_fd(), self.child_out.as_raw_fd());
            // SAFETY: the closure only calls dup2, which is async-signal-safe. dup2 clears
            // close-on-exec on the new descriptors, so exactly fds 3 and 4 are inherited.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::dup2(i, 3) < 0 || libc::dup2(o, 4) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        /// Closes the child's ends in this process and returns (reader, writer) for the parent.
        pub fn into_parent_ends(self) -> io::Result<(pipe::Receiver, pipe::Sender)> {
            let ChildPipes { child_in, child_out, parent_write, parent_read } = self;
            drop(child_in);
            drop(child_out);
            Ok((pipe::Receiver::from_owned_fd(parent_read)?, pipe::Sender::from_owned_fd(parent_write)?))
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod linux_locks {
    //! Chromium refuses a profile whose SingletonLock names another host; container hostnames
    //! change on every start, so stale locks are removed. A lock held by a live process on this
    //! host is respected (opening the same profile twice corrupts it).
    use std::path::Path;

    use crate::error::{CoreError, Result};

    fn hostname() -> String {
        let mut buf = [0u8; 256];
        // SAFETY: buffer and length are valid; the result is NUL-terminated on success.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc != 0 {
            return String::new();
        }
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    }

    pub fn clear(dir: &Path) -> Result<()> {
        let lock = dir.join("SingletonLock");
        // A symlink to "<host>-<pid>"; it dangles by design, so read the link, not the target.
        if let Ok(target) = std::fs::read_link(&lock) {
            let t = target.to_string_lossy().into_owned();
            if let Some((host, pid)) = t.rsplit_once('-') {
                if let Ok(pid) = pid.parse::<i32>() {
                    // SAFETY: signal 0 only checks that the process exists.
                    let live = unsafe { libc::kill(pid, 0) } == 0;
                    if host == hostname() && live {
                        return Err(CoreError::IdentityInUse(dir.display().to_string()));
                    }
                }
            }
        }
        for name in ["SingletonLock", "SingletonCookie", "SingletonSocket"] {
            match std::fs::remove_file(dir.join(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
}

//! Conversation runs: pick the adapter, forward its events to the UI, keep identity status
//! ("Working", agent name) current while it runs.

use crate::core_api::{HandoffKind, HandoffNotice, IdentityInfo, SharedCore};
use crate::i18n::tr_in;
use crate::shell::{CmdError, Shell, EV_CHAT};
use crate::state::RunInfo;
use burrowser_agents::detect::{find_bin, HostEnv, RealProbe};
use burrowser_agents::codex::CodexAdapter;
use burrowser_agents::acp::AcpAdapter;
use burrowser_agents::hermes::HermesAdapter;
use burrowser_agents::openclaw::OpenClawAdapter;
use burrowser_agents::opencode::OpenCodeAdapter;
use burrowser_agents::run::{AgentAdapter, ClaudeAdapter, MockAdapter, RunProject, RunRequest};
use burrowser_agents::{AgentId, ChatEvent, McpEndpoint};
use burrowser_core::mcp::{PermissionAnswer, PermissionRequest};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::Emitter;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ChatPayload<'a> {
    run_id: &'a str,
    event: &'a ChatEvent,
}

/// Sends one event of a run to the UI (`bw://chat`).
pub fn emit_chat(app: &tauri::AppHandle, run_id: &str, ev: &ChatEvent) {
    let _ = app.emit(EV_CHAT, ChatPayload { run_id, event: ev });
}

/// The real agent runs only with the real engine (the stand-in has no MCP server to call),
/// unless BURROWSER_AGENT=real forces it. BURROWSER_AGENT=mock always replays the recording.
fn use_real_agent(engine: &str) -> bool {
    match std::env::var("BURROWSER_AGENT").as_deref() {
        Ok("real") => true,
        Ok("mock") => false,
        _ => engine != "preview",
    }
}

/// Which identities a conversation may use. Every new conversation starts with `All`; the
/// person can limit it to a group or to some identities. `All` and groups are resolved when
/// each run starts, so a resumed turn sees identities and groups as they are then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatScope {
    All,
    Group { name: String },
    Identities { ids: Vec<String> },
}

/// The identities of `scope` among `all`, in the order of `all`. An empty result is an error
/// the person can act on, so nothing is sent. `noun` names what uses the scope in that message
/// ("conversation" or "task"; each has its own sentences).
pub fn resolve_scope(lang: &str, scope: &ChatScope, all: &[IdentityInfo], noun: &str) -> Result<Vec<IdentityInfo>, CmdError> {
    let picked: Vec<IdentityInfo> = match scope {
        ChatScope::All => all.to_vec(),
        ChatScope::Group { name } => {
            let n = name.trim().to_lowercase();
            all.iter().filter(|i| i.groups.iter().any(|g| g.to_lowercase() == n)).cloned().collect()
        }
        ChatScope::Identities { ids } => all.iter().filter(|i| ids.contains(&i.id)).cloned().collect(),
    };
    if !picked.is_empty() {
        return Ok(picked);
    }
    let noun = if noun == "task" { "task" } else { "conversation" };
    let message = match scope {
        ChatScope::All => tr_in(lang, "err.scope.noProfiles", &[]),
        ChatScope::Group { name } => tr_in(lang, &format!("err.scope.groupEmpty.{noun}"), &[("group", name.trim())]),
        ChatScope::Identities { ids } if ids.is_empty() => tr_in(lang, &format!("err.scope.nonePicked.{noun}"), &[]),
        ChatScope::Identities { .. } => tr_in(lang, &format!("err.scope.pickedGone.{noun}"), &[]),
    };
    Err(CmdError::new("empty_scope", message))
}

/// The English name of the language the person reads, for the agent; None when it is English.
fn person_language() -> Option<String> {
    let lang = crate::i18n::lang();
    (lang != "en").then(|| crate::i18n::language_name_en(lang).to_string())
}

/// A new MCP token for one run: 32 random bytes as hex, like the main token.
fn new_run_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// Revokes a run's token when the run task ends, whatever way it ends (also when the adapter
/// fails to start).
struct RevokeOnDrop {
    core: SharedCore,
    token: String,
}

impl Drop for RevokeOnDrop {
    fn drop(&mut self) {
        self.core.revoke_run_token(&self.token);
    }
}

/// Watches a run from outside the UI (the task runner): every event, each identity the run
/// opened, and the end. `ended` is called exactly once, after the run's state is cleaned up.
pub trait RunObserver: Send + Sync {
    fn event(&self, run_id: &str, ev: &ChatEvent);
    fn opened(&self, run_id: &str, identity_name: &str);
    fn ended(&self, run_id: &str);
    /// The run asks to do something the person must allow. Runs with an observer do not show a
    /// card in a conversation; the observer answers instead.
    fn permission(&self, _run_id: &str, _req: PermissionRequest) -> PermissionAnswer {
        PermissionAnswer::Deny { message: "The person was not there to allow this.".into() } // i18n-ignore: told to the agent
    }
}

/// Whether any conversation or task run is going.
pub fn busy(shell: &Shell) -> bool {
    !shell.runs.lock().unwrap().is_empty()
}

/// The checks `start` makes before it touches anything else.
fn precheck(agent: AgentId, prompt: &str) -> Result<&'static [&'static str], CmdError> {
    let Some(bins) = chat_bins(agent) else {
        return Err(CmdError::new("unsupported", crate::i18n::tr("err.chat.ownApp", &[("agent", agent.name())])));
    };
    if prompt.trim().is_empty() {
        return Err(CmdError::new("invalid_params", crate::i18n::tr("err.chat.noPrompt", &[])));
    }
    Ok(bins)
}

/// What a run's event loop does besides telling the observer.
trait RunEffects {
    /// Runs first for each event; returns the identity name the event opened, if any.
    async fn effects(&mut self, ev: &ChatEvent) -> Option<String>;
    /// Sends the event to the UI.
    fn emit(&self, ev: &ChatEvent);
    /// Cleans up the run's state, after the closing event.
    async fn cleanup(&mut self);
}

/// Forwards a run's events, then the closing event if the stream ended without a `Done`, then
/// cleans up, and only then tells the observer `ended`.
async fn pump(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<ChatEvent>,
    run_id: &str,
    agent: AgentId,
    observer: Option<Arc<dyn RunObserver>>,
    notice: Option<ChatEvent>,
    fx: &mut impl RunEffects,
) {
    if let Some(ev) = notice {
        fx.emit(&ev);
        if let Some(o) = &observer {
            o.event(run_id, &ev);
        }
    }
    let mut saw_done = false;
    while let Some(ev) = events.recv().await {
        if let Some(name) = fx.effects(&ev).await {
            if let Some(o) = &observer {
                o.opened(run_id, &name);
            }
        }
        fx.emit(&ev);
        if let Some(o) = &observer {
            o.event(run_id, &ev);
        }
        if matches!(ev, ChatEvent::Done { .. }) {
            saw_done = true;
            break;
        }
    }
    // the UI waits for a Done; never leave it spinning
    if let Some(ev) = closing_event(saw_done, agent) {
        fx.emit(&ev);
        if let Some(o) = &observer {
            o.event(run_id, &ev);
        }
    }
    fx.cleanup().await;
    if let Some(o) = &observer {
        o.ended(run_id);
    }
}

/// The effects of a real run on the shell.
struct ShellEffects {
    shell: Arc<Shell>,
    id: String,
    key: String,
    names: Vec<String>,
    real: bool,
    opens: OpenTracker,
    preview_session: Option<String>,
}

impl RunEffects for ShellEffects {
    async fn effects(&mut self, ev: &ChatEvent) -> Option<String> {
        if self.real {
            let opened = self.opens.push(ev);
            if let Some(name) = &opened {
                note_open(&self.shell, &self.id, name);
            }
            opened
        } else {
            let opened = preview_effects(&self.shell, &self.id, &self.names, ev, &mut self.preview_session).await;
            // the stand-in has no MCP server: mark the recorded run's browser as the real one would
            if let (Some(sid), Some(fake)) = (&self.preview_session, &self.shell.fake) {
                fake.note_run(sid, &self.key);
            }
            opened
        }
    }

    fn emit(&self, ev: &ChatEvent) {
        emit_chat(&self.shell.app, &self.id, ev);
    }

    async fn cleanup(&mut self) {
        let shell = &self.shell;
        shell.approvals.deny_run(&self.id, "stopped");
        shell.runs.lock().unwrap().remove(&self.id);
        shell.run_tokens.lock().unwrap().remove(&self.id);
        shell.agents.lock().unwrap().remove(&self.id);
        // A recorded run leaves no browser behind unless the person still has to act in it.
        if let Some(sid) = &self.preview_session {
            let waiting = shell.core.active_handoff().map(|h| &h.session_id == sid).unwrap_or(false);
            if !waiting {
                let _ = shell.core.close_identity(sid).await;
            }
        }
        shell.broadcast();
    }
}

/// `noun` names what runs in the empty-scope message ("conversation" or "task").
/// `fresh_prompt` replaces `prompt` if the agent cannot find the session to resume (tasks give
/// the whole task; conversations None, the same prompt).
#[allow(clippy::too_many_arguments)]
pub fn start(
    shell: Arc<Shell>,
    agent: AgentId,
    scope: &ChatScope,
    project_id: &str,
    noun: &str,
    prompt: &str,
    resume: Option<String>,
    fresh_prompt: Option<String>,
    observer: Option<Arc<dyn RunObserver>>,
) -> Result<(String, bool), CmdError> {
    let bins = precheck(agent, prompt)?;
    let project = shell.projects.path_for_run(project_id)?;
    let all = shell.core.identities()?;
    let scoped = resolve_scope(crate::i18n::lang(), scope, &all, noun)?;
    let names: Vec<String> = scoped.iter().map(|i| i.name.clone()).collect();
    let for_agent = agent_names(&scoped, &all);
    let ids: Vec<String> = scoped.iter().map(|i| i.id.clone()).collect();

    let real = use_real_agent(shell.core.kind());
    let adapter: Box<dyn AgentAdapter> = if real {
        let env = HostEnv::from_process(dirs::home_dir().unwrap_or_default());
        let bin = find_bin(&env, &RealProbe, bins)
            .ok_or_else(|| CmdError::new("not_installed", burrowser_agents::detect::not_installed_message(agent)))?;
        real_adapter(agent, bin, &shell.data_dir, &project)
    } else {
        Box::new(MockAdapter::inbox())
    };

    // The run gets a token of its own that reaches only these identities; the main token stays
    // with the agents the person connected.
    let token = new_run_token();
    shell.core.register_run_token(&token, ids);
    let revoke = RevokeOnDrop { core: shell.core.clone(), token: token.clone() };
    let endpoint = McpEndpoint { url: shell.core.mcp_url(), token: token.clone() };
    let mut handle = adapter
        .start(RunRequest {
            prompt: prompt.to_string(),
            identities: for_agent,
            endpoint,
            resume,
            project: Some(RunProject { path: project.clone() }),
            fresh_prompt,
            person_language: person_language(),
        })
        .map_err(CmdError::from)?;
    let run_id = uuid::Uuid::new_v4().simple().to_string();
    // before the run key is known: a task run's requests never reach a card
    if let Some(o) = &observer {
        shell.approvals.observe(&run_id, o.clone());
    }
    shell.runs.lock().unwrap().insert(run_id.clone(), handle.stopper());
    let key = burrowser_core::mcp::run_key(&token);
    {
        // keep only runs still going or still named by an open browser
        let used: std::collections::HashSet<String> = shell.core.sessions().into_iter().flat_map(|s| s.runs).collect();
        let going = shell.run_tokens.lock().unwrap().keys().cloned().collect::<std::collections::HashSet<_>>();
        let mut keys = shell.run_keys.lock().unwrap();
        crate::state::prune_run_keys(&mut keys, &used, &going);
        keys.insert(key.clone(), run_id.clone());
        // downloads of the run go to its project, while a browser it used is open
        let mut projects = shell.run_projects.lock().unwrap();
        projects.retain(|run, _| keys.values().any(|r| r == run));
        projects.insert(run_id.clone(), project.clone());
    }
    shell.run_tokens.lock().unwrap().insert(run_id.clone(), token);
    shell.agents.lock().unwrap().insert(run_id.clone(), RunInfo::new(agent.name()));
    // OpenClaw reports no tool calls, only its final answer: its whole scope shows it for the run
    if real && !reports_tool_calls(agent) {
        for n in &names {
            note_open(&shell, &run_id, n);
            if let Some(o) = &observer {
                o.opened(&run_id, n);
            }
        }
    }
    shell.broadcast();

    let id = run_id.clone();
    let notice = if real { project_notice(crate::i18n::lang(), agent) } else { None };
    tauri::async_runtime::spawn(async move {
        let _revoke = revoke;
        let mut fx = ShellEffects { shell, id: id.clone(), key, names, real, opens: OpenTracker::default(), preview_session: None };
        pump(&mut handle.events, &id, agent, observer, notice, &mut fx).await;
    });
    Ok((run_id, real))
}

/// Whether the agent's events include its tool calls (OpenClaw prints only a final envelope).
fn reports_tool_calls(agent: AgentId) -> bool {
    agent != AgentId::OpenClaw
}

/// How the agent is told about each identity: its name, or its id when another identity has the
/// same name (open_profile resolves a name to the first identity that has it).
fn agent_names(scoped: &[IdentityInfo], all: &[IdentityInfo]) -> Vec<String> {
    scoped
        .iter()
        .map(|i| if all.iter().any(|o| o.id != i.id && o.name == i.name) { i.id.clone() } else { i.name.clone() })
        .collect()
}

/// Follows a run's `open_profile` calls: an identity counts as opened once its call succeeded
/// (the result names it; else the name the agent asked for).
#[derive(Default)]
struct OpenTracker {
    pending: HashMap<String, String>,
}

impl OpenTracker {
    fn push(&mut self, ev: &ChatEvent) -> Option<String> {
        match ev {
            ChatEvent::Tool { id, name, input } if name.rsplit("__").next() == Some("open_profile") => {
                self.pending.insert(id.clone(), input["profile"].as_str().unwrap_or_default().to_string());
                None
            }
            ChatEvent::ToolResult { id, ok, output } => {
                let asked = self.pending.remove(id)?;
                if !ok {
                    return None;
                }
                let named = output
                    .as_deref()
                    .and_then(|o| serde_json::from_str::<serde_json::Value>(o).ok())
                    .and_then(|v| v["profile"].as_str().map(str::to_string));
                named.or(Some(asked)).filter(|n| !n.trim().is_empty())
            }
            _ => None,
        }
    }
}

/// The run opened this identity: from now on it shows the run's agent.
fn note_open(shell: &Shell, run_id: &str, name: &str) {
    let added = shell.agents.lock().unwrap().get_mut(run_id).is_some_and(|r| r.opened(name));
    if !added {
        return;
    }
    let id = shell.core.identities().ok().and_then(|l| l.into_iter().find(|i| i.name.eq_ignore_ascii_case(name)).map(|i| i.id));
    if let Some(id) = id {
        shell.crashed.lock().unwrap().remove(&id);
    }
    shell.broadcast();
}

/// Executable names for the agents Burrowser can chat with; None for the rest.
fn chat_bins(agent: AgentId) -> Option<&'static [&'static str]> {
    match agent {
        AgentId::Claude => Some(&["claude"]),
        AgentId::Codex => Some(&["codex"]),
        AgentId::OpenCode => Some(&["opencode"]),
        AgentId::OpenClaw => Some(&["openclaw"]),
        AgentId::Hermes => Some(&["hermes"]),
        AgentId::Gemini => Some(&["gemini"]),
        AgentId::Copilot => Some(&["copilot"]),
        AgentId::Grok => Some(&["grok"]),
        AgentId::Qwen => Some(&["qwen"]),
        AgentId::Cursor | AgentId::ClaudeDesktop | AgentId::Windsurf | AgentId::Cline | AgentId::Kiro => None,
    }
}

/// Where the agent works. Claude and Codex work in the project folder; the other agents cannot
/// use project files yet and keep a private folder of their own under Burrowser's data dir.
fn agent_cwd(agent: AgentId, data_dir: &Path, project: &Path) -> PathBuf {
    let ws = data_dir.join("workspace");
    match agent {
        AgentId::Claude | AgentId::Codex => project.to_path_buf(),
        AgentId::OpenCode => ws.join("opencode"),
        AgentId::OpenClaw => ws.join("openclaw"),
        AgentId::Hermes => ws.join("hermes"),
        other => ws.join(other.name().to_lowercase().replace(' ', "-")),
    }
}

/// What the person is told at the start of a run when the agent cannot use the project's files.
fn project_notice(lang: &str, agent: AgentId) -> Option<ChatEvent> {
    let text = match agent {
        AgentId::Codex => tr_in(lang, "chatNotice.codexReadOnly", &[]),
        AgentId::OpenCode
        | AgentId::OpenClaw
        | AgentId::Hermes
        | AgentId::Gemini
        | AgentId::Copilot
        | AgentId::Grok
        | AgentId::Qwen => {
            tr_in(lang, "chatNotice.privateFolder", &[("agent", agent.name())])
        }
        _ => return None,
    };
    Some(ChatEvent::Notice { text })
}

/// The person's private places under the home folder that a project run never reads: keys and
/// secret stores, personal files, system keychains, mail and messages, and every browser's own
/// profile (cookies). Developer tool configs (npm, docker, kubectl, gh) are left out on purpose:
/// denying them would stop ordinary builds in the project. Paths missing on this system are
/// harmless entries. A folder that contains the project is dropped later, in `project_settings`.
const PRIVATE_HOME_PATHS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".password-store",
    ".netrc",
    ".git-credentials",
    "Documents",
    "Desktop",
    "Downloads",
    "Pictures",
    "Movies",
    "Videos",
    "Music",
    "Library/Keychains",
    "Library/Mail",
    "Library/Messages",
    "Library/Cookies",
    "Library/Safari",
    "Library/Application Support/Google/Chrome", // i18n-ignore: file path
    "Library/Application Support/Chromium", // i18n-ignore: file path
    "Library/Application Support/Microsoft Edge", // i18n-ignore: file path
    "Library/Application Support/BraveSoftware", // i18n-ignore: file path
    "Library/Application Support/Firefox", // i18n-ignore: file path
    "Library/Application Support/Arc", // i18n-ignore: file path
    ".config/google-chrome",
    ".config/chromium",
    ".config/microsoft-edge",
    ".config/BraveSoftware",
    ".mozilla",
    ".local/share/keyrings",
    "OneDrive",
    "AppData/Local/Google/Chrome", // i18n-ignore: file path
    "AppData/Local/Chromium", // i18n-ignore: file path
    "AppData/Local/Microsoft/Edge", // i18n-ignore: file path
    "AppData/Local/BraveSoftware", // i18n-ignore: file path
    "AppData/Local/Vivaldi", // i18n-ignore: file path
    "AppData/Roaming/Opera Software", // i18n-ignore: file path
    "AppData/Roaming/Mozilla", // i18n-ignore: file path
    "AppData/Local/Microsoft/Credentials", // i18n-ignore: file path
    "AppData/Roaming/Microsoft/Credentials", // i18n-ignore: file path
    "AppData/Roaming/Microsoft/Protect", // i18n-ignore: file path
];

/// What Claude may not read (Read tool and sandboxed Bash): Burrowser's data, the browser profiles
/// (cookies of every identity, not only the ones this run may use) and the person's private places
/// ([`PRIVATE_HOME_PATHS`]). With the default layout the whole ~/.burrowser goes; a profiles dir set
/// elsewhere goes alone.
fn claude_deny_read(data_dir: &Path, profiles_dir: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut deny = vec![data_dir.to_path_buf()];
    let burrowser_root = profiles_dir.parent().filter(|p| p.file_name().is_some_and(|n| n == ".burrowser"));
    deny.push(burrowser_root.unwrap_or(profiles_dir).to_path_buf());
    // without a known home folder there is nothing to protect there (and no relative paths)
    if let Some(home) = home.filter(|h| h.is_absolute()) {
        deny.extend(PRIVATE_HOME_PATHS.iter().map(|p| home.join(p)));
    }
    deny
}

fn real_adapter(agent: AgentId, bin: PathBuf, data_dir: &Path, project: &Path) -> Box<dyn AgentAdapter> {
    let cwd = agent_cwd(agent, data_dir, project);
    match agent {
        AgentId::Codex => Box::new(CodexAdapter { bin, cwd }),
        AgentId::OpenCode => Box::new(OpenCodeAdapter { bin, cwd }),
        AgentId::OpenClaw => Box::new(OpenClawAdapter { bin, cwd }),
        AgentId::Hermes => Box::new(HermesAdapter { bin, cwd }),
        AgentId::Gemini | AgentId::Copilot | AgentId::Grok | AgentId::Qwen => {
            let tools = burrowser_core::mcp::TOOL_NAMES.iter().map(|t| t.to_string()).collect();
            Box::new(AcpAdapter { agent, bin, cwd, tools })
        }
        _ => {
            let home = dirs::home_dir();
            let deny_read = claude_deny_read(data_dir, &crate::real_core::profiles_dir(), home.as_deref());
            Box::new(ClaudeAdapter { bin, cwd, secrets_dir: data_dir.join("run"), deny_read, data_dir: data_dir.to_path_buf() })
        }
    }
}

/// The identity a recorded run opens: the one it asks for when the conversation may use it,
/// else the first one it may use.
fn preview_target<'a>(asked: &str, allowed: &'a [String]) -> Option<&'a String> {
    allowed.iter().find(|n| n.eq_ignore_ascii_case(asked.trim())).or_else(|| allowed.first())
}

/// With the stand-in engine, mirror what the real MCP server would do for the recorded tool calls.
/// Returns the identity name when the event opened one.
async fn preview_effects(shell: &Arc<Shell>, run_id: &str, allowed: &[String], ev: &ChatEvent, session: &mut Option<String>) -> Option<String> {
    let ChatEvent::Tool { name, input, .. } = ev else { return None };
    let fake = shell.fake.as_ref()?;
    match name.rsplit("__").next().unwrap_or_default() {
        "open_profile" => {
            let target = preview_target(input["profile"].as_str().unwrap_or_default(), allowed)?;
            if let Ok(s) = shell.core.open_identity(target).await {
                *session = Some(s.id);
                note_open(shell, run_id, target);
                return Some(target.clone());
            }
        }
        "navigate" => {
            if let (Some(sid), Some(url)) = (session.clone(), input["url"].as_str()) {
                fake.simulate_navigate(&sid, url);
                shell.broadcast();
            }
        }
        "request_human" => {
            if let Some(sid) = session.clone() {
                fake.simulate_handoff(HandoffNotice {
                    session_id: sid,
                    identity: String::new(),
                    identity_name: String::new(),
                    kind: HandoffKind::Manual,
                    host: "www.linkedin.com".into(),
                    note: input["reason"].as_str().map(str::to_string),
                });
                shell.broadcast();
            }
        }
        _ => {}
    }
    None
}

/// The `Done` to send when a run's events ended without one.
fn closing_event(saw_done: bool, agent: AgentId) -> Option<ChatEvent> {
    (!saw_done).then(|| burrowser_agents::run::failed(format!("{} stopped without an answer.", agent.name())))
}

/// Asks every run to stop (Hermes gets its `session/cancel`) and waits until they have all
/// ended, at most `limit`. True when they all ended in time.
pub async fn stop_all(shell: &Shell, limit: std::time::Duration) -> bool {
    for s in shell.runs.lock().unwrap().values_mut() {
        s.stop();
    }
    shell.core.revoke_all_run_tokens();
    wait_until(|| shell.runs.lock().unwrap().is_empty(), limit).await
}

/// Polls `done` every 25 ms until it holds or `limit` passes.
async fn wait_until(done: impl Fn() -> bool, limit: std::time::Duration) -> bool {
    let end = tokio::time::Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if tokio::time::Instant::now() >= end {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// Stops a run: what it waits for the person to allow is declined first. Its token stops
/// working right away, before the agent has exited.
pub fn stop(shell: &Shell, run_id: &str) -> bool {
    shell.approvals.deny_run(run_id, "stopped");
    if let Some(t) = shell.run_tokens.lock().unwrap().remove(run_id) {
        shell.core.revoke_run_token(&t);
    }
    match shell.runs.lock().unwrap().get_mut(run_id) {
        Some(s) => {
            s.stop();
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    fn ident(id: &str, name: &str, groups: &[&str]) -> IdentityInfo {
        IdentityInfo { id: id.into(), name: name.into(), created_at: 1, last_used_at: None, groups: groups.iter().map(|g| g.to_string()).collect() }
    }

    fn names(r: Result<Vec<IdentityInfo>, CmdError>) -> Vec<String> {
        r.unwrap().into_iter().map(|i| i.name).collect()
    }

    #[test]
    fn scopes_resolve_to_identities_when_the_run_starts() {
        let all = [ident("w", "Work", &["Jobs"]), ident("s", "Shop", &["home"]), ident("p", "Personal", &["Home", "jobs"])];
        assert_eq!(names(resolve_scope("en", &ChatScope::All, &all, "conversation")), ["Work", "Shop", "Personal"]);
        assert_eq!(names(resolve_scope("en", &ChatScope::Group { name: " HOME ".into() }, &all, "conversation")), ["Shop", "Personal"]);
        // listed in the identities' order, unknown ids ignored
        let some = ChatScope::Identities { ids: vec!["p".into(), "gone".into(), "w".into()] };
        assert_eq!(names(resolve_scope("en", &some, &all, "conversation")), ["Work", "Personal"]);
        // a later turn resolves again: the group follows the identities
        let moved = [ident("w", "Work", &["Jobs"]), ident("s", "Shop", &[]), ident("p", "Personal", &["Home"])];
        assert_eq!(names(resolve_scope("en", &ChatScope::Group { name: "home".into() }, &moved, "conversation")), ["Personal"]);
    }

    #[test]
    fn an_empty_scope_blocks_the_send_with_a_clear_message() {
        let all = [ident("w", "Work", &[])];
        let e = |s: ChatScope, l: &[IdentityInfo]| resolve_scope("en", &s, l, "conversation").unwrap_err();
        assert_eq!(e(ChatScope::All, &[]).message, "Make a profile first. Your agent needs one to work in.");
        let g = e(ChatScope::Group { name: "Travel".into() }, &all);
        assert_eq!(g.code, "empty_scope");
        assert_eq!(g.message, "No profile is in the group Travel any more. Pick other profiles for this conversation.");
        assert_eq!(e(ChatScope::Identities { ids: vec![] }, &all).message, "Pick at least one profile for this conversation.");
        assert!(e(ChatScope::Identities { ids: vec!["gone".into()] }, &all).message.starts_with("The profiles you picked no longer exist."));
    }

    #[test]
    fn the_scope_comes_from_the_ui_as_tagged_json() {
        let p = |v: serde_json::Value| serde_json::from_value::<ChatScope>(v).unwrap();
        assert_eq!(p(serde_json::json!({ "kind": "all" })), ChatScope::All);
        assert_eq!(p(serde_json::json!({ "kind": "group", "name": "Work" })), ChatScope::Group { name: "Work".into() });
        assert_eq!(p(serde_json::json!({ "kind": "identities", "ids": ["a"] })), ChatScope::Identities { ids: vec!["a".into()] });
    }

    #[test]
    fn an_identity_counts_as_opened_once_open_identity_succeeded() {
        let tool = |id: &str, name: &str, who: &str| ChatEvent::Tool { id: id.into(), name: name.into(), input: serde_json::json!({ "profile": who }) };
        let result = |id: &str, ok: bool, out: Option<&str>| ChatEvent::ToolResult { id: id.into(), ok, output: out.map(str::to_string) };
        let mut t = OpenTracker::default();
        assert_eq!(t.push(&tool("a", "mcp__burrowser__open_profile", "shop")), None);
        // the result names the identity as stored
        assert_eq!(t.push(&result("a", true, Some(r#"{"sessionId":"s1","profile":"Shop"}"#))).as_deref(), Some("Shop"));
        // refused (out of scope) or failed: not opened
        t.push(&tool("b", "burrowser_open_profile", "Bank"));
        assert_eq!(t.push(&result("b", false, Some("This conversation may not use the profile"))), None);
        // a result without JSON falls back to the name asked for
        t.push(&tool("c", "open_profile", "Work"));
        assert_eq!(t.push(&result("c", true, Some("opened"))).as_deref(), Some("Work"));
        // other tools are ignored
        t.push(&tool("d", "mcp__burrowser__navigate", "x"));
        assert_eq!(t.push(&result("d", true, Some(r#"{"profile":"x"}"#))), None);
    }

    #[test]
    fn identities_that_share_a_name_are_given_to_the_agent_by_id() {
        let all = [ident("shop", "Shop", &[]), ident("shop-2", "Shop", &[]), ident("w", "Work", &[])];
        assert_eq!(agent_names(&all[1..], &all), ["shop-2", "Work"]);
        assert_eq!(agent_names(&all[2..], &all), ["Work"]);
    }

    #[test]
    fn only_openclaw_runs_without_tool_events() {
        assert!(!reports_tool_calls(AgentId::OpenClaw));
        assert!(reports_tool_calls(AgentId::Claude) && reports_tool_calls(AgentId::Hermes) && reports_tool_calls(AgentId::Codex));
    }

    #[test]
    fn a_recorded_run_opens_an_identity_it_may_use() {
        let allowed = vec!["Shop".to_string(), "Personal".to_string()];
        assert_eq!(preview_target("personal", &allowed).map(String::as_str), Some("Personal"));
        // the recording asks for Work, which this conversation may not use
        assert_eq!(preview_target("Work", &allowed).map(String::as_str), Some("Shop"));
        assert_eq!(preview_target("Work", &[]), None);
    }

    #[test]
    fn run_tokens_are_random_hex() {
        let (a, b) = (new_run_token(), new_run_token());
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn a_run_that_ended_without_done_gets_one() {
        assert_eq!(closing_event(true, AgentId::Hermes), None);
        let ev = closing_event(false, AgentId::Hermes).unwrap();
        assert!(matches!(ev, ChatEvent::Done { ok: false, error: Some(e), .. } if e == "Hermes stopped without an answer."));
    }

    #[tokio::test]
    async fn waiting_for_runs_is_bounded() {
        let n = AtomicU32::new(0);
        assert!(wait_until(|| n.fetch_add(1, Ordering::SeqCst) >= 2, Duration::from_secs(2)).await);
        let t = std::time::Instant::now();
        assert!(!wait_until(|| false, Duration::from_millis(100)).await);
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[derive(Default)]
    struct Recorder {
        log: std::sync::Mutex<Vec<String>>,
    }

    impl RunObserver for Recorder {
        fn event(&self, run_id: &str, _ev: &ChatEvent) {
            self.log.lock().unwrap().push(format!("event {run_id}"));
        }
        fn opened(&self, run_id: &str, identity_name: &str) {
            self.log.lock().unwrap().push(format!("opened {run_id} {identity_name}"));
        }
        fn ended(&self, run_id: &str) {
            self.log.lock().unwrap().push(format!("ended {run_id}"));
        }
    }

    struct TestEffects {
        log: Arc<Recorder>,
        opens: OpenTracker,
        sent: std::cell::RefCell<Vec<ChatEvent>>,
    }

    impl RunEffects for TestEffects {
        async fn effects(&mut self, ev: &ChatEvent) -> Option<String> {
            self.opens.push(ev)
        }
        fn emit(&self, ev: &ChatEvent) {
            self.sent.borrow_mut().push(ev.clone());
        }
        async fn cleanup(&mut self) {
            self.log.log.lock().unwrap().push("cleanup".into());
        }
    }

    #[tokio::test]
    async fn observer_sees_every_event_then_ended() {
        let adapter = MockAdapter { delay: Duration::ZERO, ..MockAdapter::inbox() };
        let req = RunRequest {
            prompt: "go".into(),
            identities: vec!["Work".into()],
            endpoint: McpEndpoint { url: "http://127.0.0.1:1/mcp".into(), token: "t".into() },
            resume: None,
            project: None,
            fresh_prompt: None,
            person_language: None,
        };
        let mut handle = adapter.start(req).unwrap();
        let rec = Arc::new(Recorder::default());
        let observer: Arc<dyn RunObserver> = rec.clone();
        let mut fx = TestEffects { log: rec.clone(), opens: OpenTracker::default(), sent: Default::default() };
        pump(&mut handle.events, "r1", AgentId::Claude, Some(observer), None, &mut fx).await;
        let log = rec.log.lock().unwrap().clone();
        let events = log.iter().filter(|l| l.starts_with("event ")).count();
        assert!(events > 1);
        assert_eq!(events, fx.sent.borrow().len());
        assert!(log.contains(&"opened r1 Work".to_string()));
        assert_eq!(log.iter().filter(|l| l.starts_with("ended ")).count(), 1);
        // cleanup, then ended, both after the last event
        let n = log.len();
        assert_eq!(&log[n - 2..], ["cleanup", "ended r1"]);
        assert!(log[..n - 2].iter().all(|l| l.starts_with("event ") || l.starts_with("opened ")));
    }

    #[tokio::test]
    async fn a_stream_that_ends_without_done_is_closed_and_ended_once() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(ChatEvent::Text { id: "a".into(), text: "hi".into() }).ok();
        drop(tx);
        let rec = Arc::new(Recorder::default());
        let observer: Arc<dyn RunObserver> = rec.clone();
        let mut fx = TestEffects { log: rec.clone(), opens: OpenTracker::default(), sent: Default::default() };
        pump(&mut rx, "r2", AgentId::Hermes, Some(observer), None, &mut fx).await;
        let sent = fx.sent.borrow();
        assert_eq!(sent.len(), 2);
        assert!(matches!(sent[1], ChatEvent::Done { ok: false, .. }));
        assert_eq!(*rec.log.lock().unwrap(), ["event r2", "event r2", "cleanup", "ended r2"]);
    }

    #[test]
    fn a_start_that_fails_validation_never_reaches_the_observer() {
        // `start` runs this check before it touches the shell, a token or the observer
        assert_eq!(precheck(AgentId::Claude, "  ").unwrap_err().code, "invalid_params");
        assert_eq!(precheck(AgentId::Cursor, "go").unwrap_err().code, "unsupported");
        assert!(precheck(AgentId::Claude, "go").is_ok());
        for id in [AgentId::Gemini, AgentId::Copilot, AgentId::Grok, AgentId::Qwen] {
            assert!(precheck(id, "go").is_ok());
            let (data, project) = (Path::new("/d"), Path::new("/p"));
            assert!(agent_cwd(id, data, project).starts_with("/d/workspace"));
            assert!(project_notice("en", id).is_some());
            assert_eq!(real_adapter(id, "/bin/x".into(), data, project).id(), id);
        }
    }

    #[test]
    fn the_scope_goes_back_to_the_ui_as_tagged_json() {
        let v = serde_json::to_value(ChatScope::Group { name: "Work".into() }).unwrap();
        assert_eq!(v, serde_json::json!({ "kind": "group", "name": "Work" }));
    }

    fn store(dir: &Path) -> crate::projects::ProjectStore {
        crate::projects::ProjectStore::open(&dir.join("data"), &dir.join("home"))
    }

    #[test]
    fn a_missing_project_refuses_to_start() {
        let dir = tempfile::tempdir().unwrap();
        let projects = store(dir.path());
        let extra = dir.path().join("extra");
        std::fs::create_dir_all(&extra).unwrap();
        let id = projects.add(&extra).unwrap().id;
        assert!(projects.path_for_run(&id).is_ok());
        std::fs::remove_dir_all(&extra).unwrap();
        assert_eq!(projects.path_for_run(&id).unwrap_err().code, "project_missing");
        // the default project's folder is made again instead
        let def = projects.default_project().id;
        std::fs::remove_dir_all(dir.path().join("home")).unwrap();
        assert!(projects.path_for_run(&def).is_ok());
        assert_eq!(projects.path_for_run("nope").unwrap_err().code, "not_found");
    }

    #[test]
    fn claude_runs_in_the_project_folder() {
        let data = Path::new("/data");
        let project = Path::new("/home/me/Burrowser");
        assert_eq!(agent_cwd(AgentId::Claude, data, project), project);
        assert_eq!(agent_cwd(AgentId::Codex, data, project), project);
        assert!(project_notice("en", AgentId::Claude).is_none());
    }

    #[test]
    fn claude_may_not_read_the_browser_profiles_or_burrowser_data() {
        let data = Path::new("/data/Burrowser");
        // absolute on this system: a relative home is ignored
        let home = Path::new(if cfg!(windows) { "C:/Users/me" } else { "/home/me" });
        // the default layout: all of ~/.burrowser (profiles with cookies, engine cache)
        let d = claude_deny_read(data, &home.join(".burrowser/profiles"), Some(home));
        assert_eq!(&d[..2], [data.to_path_buf(), home.join(".burrowser")]);
        assert_eq!(d.len(), 2 + PRIVATE_HOME_PATHS.len());
        for private in [".ssh", ".aws", ".gnupg", ".netrc", "Documents", "Desktop", "Downloads", "Library/Keychains", "AppData/Local/Google/Chrome", "AppData/Roaming/Microsoft/Protect"] {
            assert!(d.contains(&home.join(private)), "{private} is not denied");
        }
        // developer tool configs stay readable so builds in the project work
        for tool in [".npmrc", ".docker", ".kube", ".config/gh", ".cargo"] {
            assert!(!d.contains(&home.join(tool)), "{tool} must stay readable");
        }
        // a profiles dir set elsewhere: only that dir, never its parent
        let d = claude_deny_read(data, Path::new("/tmp/test-profiles"), None);
        assert_eq!(d, vec![data.to_path_buf(), PathBuf::from("/tmp/test-profiles")]);
    }

    #[test]
    fn opencode_stays_in_the_private_folder_and_says_so() {
        let data = Path::new("/data");
        let project = Path::new("/home/me/Burrowser");
        assert_eq!(agent_cwd(AgentId::OpenCode, data, project), data.join("workspace/opencode"));
        assert_eq!(agent_cwd(AgentId::Hermes, data, project), data.join("workspace/hermes"));
        assert_eq!(agent_cwd(AgentId::OpenClaw, data, project), data.join("workspace/openclaw"));
        let text = |a| match project_notice("en", a) {
            Some(ChatEvent::Notice { text }) => text,
            other => panic!("no notice: {other:?}"),
        };
        assert_eq!(text(AgentId::OpenCode), "OpenCode can't use project files yet. It works in a private folder.");
        assert_eq!(text(AgentId::Hermes), "Hermes can't use project files yet. It works in a private folder.");
        assert_eq!(text(AgentId::Codex), "Codex can only read project files for now.");
    }

    #[tokio::test]
    async fn the_notice_comes_first() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(burrowser_agents::run::failed("x".to_string())).ok();
        drop(tx);
        let rec = Arc::new(Recorder::default());
        let mut fx = TestEffects { log: rec.clone(), opens: OpenTracker::default(), sent: Default::default() };
        let notice = project_notice("en", AgentId::Codex);
        pump(&mut rx, "r3", AgentId::Codex, None, notice, &mut fx).await;
        let sent = fx.sent.borrow();
        assert!(matches!(sent[0], ChatEvent::Notice { .. }));
        assert!(matches!(sent[1], ChatEvent::Done { .. }));
    }
}

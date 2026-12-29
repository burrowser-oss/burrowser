//! Shell state shared by commands, the tray, the toast window and background tasks.

use crate::account::{after_check, normalize_key, AccountClient, AccountError, AccountState, EngineTokenCache, Fetch};
use crate::copy::{handoff_view, tray_status, HandoffView};
use crate::handback::{Ended, HandoffTracker};
use crate::i18n::tr;
use crate::core_api::{CoreError, CoreEvent, HandoffNotice, LicenseProvider, SharedCore};
use crate::fake_core::FakeCore;
use crate::settings::{self, Settings};
use crate::signin_gate::{Prompt, SignInGate, WaitError, Waiter, SIGN_IN_WAIT};
use crate::state::{agents_by_identity, browser_views, identity_views, BrowserView, IdentityView, Inputs, RunInfo};
use async_trait::async_trait;
use burrowser_agents::mcp_config::{build_mcp_config, MCP_PORT};
use burrowser_agents::run::Stopper;
use burrowser_agents::{ConnectPlan, McpEndpoint};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

pub const EV_STATE: &str = "bw://state";
pub const EV_IDENTITIES: &str = "bw://identities";
pub const EV_BROWSERS: &str = "bw://browsers";
/// The sync state of one profile changed: `{ id }`.
pub const EV_SYNC: &str = "bw://sync";
/// A message for the main window's toasts (errors from the tray and other background actions).
pub const EV_NOTICE: &str = "bw://notice";
pub const EV_ACCOUNT: &str = "bw://account";
pub const EV_LANGUAGE: &str = "bw://language";
pub const EV_CHAT: &str = "bw://chat";
pub const EV_SIGNIN_ERROR: &str = "bw://signin-error";
pub const EV_HANDED_BACK: &str = "bw://handed-back";
/// A sign-in link was checked with the server; the UI asks "Sign in as <email>?".
pub const EV_SIGNIN_CONFIRM: &str = "bw://signin-confirm";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    pub version: String,
    /// "engine", "preview" (BURROWSER_CORE=fake) or "unavailable" (did not start).
    pub engine: String,
    /// Why the engine did not start, when `engine` is "unavailable".
    pub engine_error: Option<String>,
    pub mcp_url: String,
    pub mcp_listening: bool,
    pub sessions: usize,
    pub handoff: Option<HandoffView>,
    pub queued: usize,
    /// account, env or none
    pub license: String,
    pub server_url: String,
    /// The server "Use default" goes back to (`account::DEFAULT_SERVER`, per build).
    pub default_server_url: String,
    pub onboarded: bool,
    pub tray_status: String,
    /// The sign-in sheet is up because a browser is about to start while nobody is signed in:
    /// "agent" while an agent waits, "person" while only the person does. None otherwise.
    pub sign_in: Option<Prompt>,
    /// The person is among the sign-in waiters (their own Open), even when `sign_in` is "agent":
    /// the sheet then always comes up.
    pub sign_in_person: bool,
    /// The engine download in progress, or the last one that failed; follow `bw://kernel`.
    pub kernel_download: Option<crate::kernel_ui::KernelDownload>,
    /// Permission requests in conversations waiting for the person (they count as "needs you").
    pub approvals: usize,
}

/// Command error as the UI sees it.
#[derive(Debug, Clone, Serialize)]
pub struct CmdError {
    pub code: String,
    pub message: String,
}

impl CmdError {
    pub fn new(code: &str, m: impl Into<String>) -> Self {
        Self { code: code.into(), message: m.into() }
    }
}

impl From<CoreError> for CmdError {
    fn from(e: CoreError) -> Self {
        Self::new(e.code, e.message)
    }
}

impl From<AccountError> for CmdError {
    fn from(e: AccountError) -> Self {
        Self { code: e.code, message: e.message }
    }
}

/// A stale connect preview (`Changed` or `UnknownPlan`): the UI offers "Review again".
pub const PREVIEW_STALE: &str = "preview_stale";

impl From<burrowser_agents::AgentError> for CmdError {
    fn from(e: burrowser_agents::AgentError) -> Self {
        agent_error(crate::i18n::lang(), e)
    }
}

/// An agents-crate error in the person's words.
pub fn agent_error(lang: &str, e: burrowser_agents::AgentError) -> CmdError {
    use burrowser_agents::AgentError as E;
    let t = |key: &str, vars: &[(&str, &str)]| crate::i18n::tr_in(lang, key, vars);
    match e {
        E::Changed { path } => CmdError::new(PREVIEW_STALE, t("err.agent.changed", &[("path", &path)])),
        E::UnknownPlan => CmdError::new(PREVIEW_STALE, t("err.agent.previewStale", &[])),
        E::NotInstalled(agent) => CmdError::new("agent", t("err.agent.notInstalled", &[("agent", agent)])),
        E::NotConnectable(agent) => CmdError::new("agent", t("err.agent.notConnectable", &[("agent", agent)])),
        E::Unparseable { path, format, detail } => {
            CmdError::new("agent", t("err.agent.unparseable", &[("path", &path), ("format", format), ("detail", &detail)]))
        }
        E::Write { path, source } => CmdError::new("agent", t("err.agent.write", &[("path", &path), ("detail", &source.to_string())])),
        E::Command { command, detail } => CmdError::new("agent", t("err.agent.command", &[("command", &command), ("detail", &detail)])),
        E::Spawn { agent, detail } => CmdError::new("agent", t("err.agent.spawn", &[("agent", agent), ("detail", &detail)])),
    }
}

pub struct Shell {
    pub app: AppHandle,
    pub core: SharedCore,
    /// Present while the stand-in core is used; drives demo handoffs from the mock agent.
    pub fake: Option<Arc<FakeCore>>,
    pub data_dir: PathBuf,
    pub mcp_token: String,
    pub settings: Mutex<Settings>,
    pub account: Mutex<AccountState>,
    pub client: AccountClient,
    pub license: Arc<EngineTokenCache>,
    /// The key in use, kept so a plan check does not read the keychain again.
    pub signed_key: Mutex<Option<String>>,
    /// When the plan was last checked with the server.
    pub plan_checked: Mutex<Option<std::time::Instant>>,
    pub runs: Mutex<HashMap<String, Stopper>>,
    /// run id -> agent and the identities it opened, for the runs in progress
    pub agents: Mutex<HashMap<String, RunInfo>>,
    /// run id -> the run's own MCP token (limited to the run's identities), revoked when the
    /// run ends or is stopped
    pub run_tokens: Mutex<HashMap<String, String>>,
    /// Connect plans shown to the person, by plan id. Connecting applies exactly one of these.
    pub plans: Mutex<HashMap<String, ConnectPlan>>,
    /// A sign-in link that was verified and waits for the person to confirm.
    pub pending_link: Mutex<Option<(String, crate::account::AccountInfo)>>,
    pub crashed: Mutex<HashSet<String>>,
    /// Handoffs seen start and not yet handed back.
    pub handoffs: Mutex<HandoffTracker>,
    /// Browser starts waiting for the person to sign in.
    pub signin: Arc<SignInGate>,
    /// Run key (see `burrowser_core::mcp::run_key`) -> run id of every run since start, so a
    /// conversation can find the browsers its runs used after they ended.
    pub run_keys: Mutex<HashMap<String, String>>,
    /// Run id -> the project folder it works in, for the runs in `run_keys` (downloads go there).
    pub run_projects: Mutex<HashMap<String, PathBuf>>,
    /// Live views of browsers shown in the chat panel.
    pub live: Arc<crate::live::LiveViews>,
    /// Scheduled tasks and their run records.
    pub tasks: Arc<crate::tasks::TaskStore>,
    /// Projects: folders that conversations and tasks belong to.
    pub projects: crate::projects::ProjectStore,
    /// Runs the tasks; set once right after the shell is made (it needs the shell).
    pub runner: std::sync::OnceLock<Arc<crate::task_runner::TaskRunner>>,
    /// Downloads and updates the browser engine; None when it comes from elsewhere
    /// (BURROWSER_KERNEL, a development build) or the core is the preview or did not start.
    pub kernels: Option<Arc<burrowser_core::engine::kernel_manager::KernelManager>>,
    /// The engine download the UI and the tray follow.
    pub kernel_activity: crate::kernel_ui::KernelActivity,
    /// Permission requests of runs waiting for the person.
    pub approvals: Arc<crate::approvals::Approvals>,
}

/// How long to wait for the window to be tucked away after a handoff ends before saying so
/// without claiming it.
const TUCK_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// What an agent is told when the person did not sign in (dismissed or timed out).
// i18n-ignore: told to the agent
pub const NOT_SIGNED_IN: &str = "The person is not signed in to Burrowser.";
/// The error code for it (the core keeps it as `SignInRequired`).
pub const SIGN_IN_REQUIRED: &str = "sign_in_required";

/// Lets the real core ask for the kernel license. Signed out, the request waits for the person
/// to sign in (the core only asks right before it starts a browser), like a handoff.
pub struct ShellLicense(pub Arc<EngineTokenCache>, pub Arc<SignInGate>);

#[async_trait]
impl LicenseProvider for ShellLicense {
    async fn token(&self) -> Result<String, CoreError> {
        // A sign-in that lands between a failed token and the wait is seen by the wait (it
        // returns at once); a few rounds cover a sign-out racing with it.
        for _ in 0..3 {
            match self.0.token().await {
                Ok(t) => return Ok(t),
                Err(e) if e.code == "not_signed_in" => {
                    self.1.wait(Waiter::Agent, SIGN_IN_WAIT).await.map_err(|_| CoreError::with_code(SIGN_IN_REQUIRED, NOT_SIGNED_IN))?;
                }
                Err(e) => return Err(CoreError::new(e.message)),
            }
        }
        Err(CoreError::with_code(SIGN_IN_REQUIRED, NOT_SIGNED_IN))
    }
}

impl Shell {
    pub fn endpoint(&self) -> McpEndpoint {
        McpEndpoint { url: self.core.mcp_url(), token: self.mcp_token.clone() }
    }

    pub fn mcp_config(&self) -> String {
        build_mcp_config(&self.mcp_token, MCP_PORT)
    }

    /// The session's profile name; empty when the session is not known.
    fn identity_of(&self, session_id: &str) -> String {
        self.core.sessions().into_iter().find(|s| s.id == session_id).map(|s| s.identity_name).unwrap_or_default()
    }

    fn agent_for(&self, identity: &str) -> Option<String> {
        let agents = agents_by_identity(&self.agents.lock().unwrap());
        agents.iter().find(|(k, _)| !identity.is_empty() && k.eq_ignore_ascii_case(identity)).map(|(_, v)| v.clone())
    }

    fn waiting_on(&self, n: HandoffNotice) -> Waiting {
        let identity = if n.identity_name.is_empty() { self.identity_of(&n.session_id) } else { n.identity_name.clone() };
        let shown = self.core.sessions().iter().any(|s| s.id == n.session_id && s.shown);
        let agent = self.agent_for(&identity);
        Waiting::Handoff { notice: n, identity, agent, shown }
    }

    /// Who waits on the person now: the active handoff, else an agent waiting for sign-in.
    fn waiting(&self) -> Waiting {
        match self.core.active_handoff() {
            Some(n) => self.waiting_on(n),
            None if self.signin.prompt() == Some(Prompt::Agent) => Waiting::SignIn,
            None => Waiting::Nobody,
        }
    }

    pub fn handoff_view_of(&self, n: &HandoffNotice) -> HandoffView {
        card(crate::i18n::lang(), &self.waiting_on(n.clone())).expect("a handoff has a card")
    }

    /// The active handoff, else the sign-in an agent waits for (shown like a handoff).
    pub fn current_handoff(&self) -> Option<HandoffView> {
        card(crate::i18n::lang(), &self.waiting())
    }

    /// Before a browser starts for the person: signed out, the sign-in sheet comes up and this
    /// waits for it. `sign_in_cancelled` when the person closes it (the UI says nothing then).
    pub async fn signed_in_for_person(&self) -> Result<(), CmdError> {
        if self.license.source() != "none" {
            return Ok(());
        }
        self.signin.wait(Waiter::Person, SIGN_IN_WAIT).await.map_err(|e| match e {
            WaitError::Dismissed => CmdError::new("sign_in_cancelled", tr("err.signIn.toOpen", &[])),
            WaitError::TimedOut => CmdError::new(SIGN_IN_REQUIRED, tr("err.signIn.toOpen", &[])),
        })
    }

    pub fn snapshot(&self) -> AppSnapshot {
        self.snapshot_in(crate::i18n::lang())
    }

    /// The state with its words in `lang`.
    pub fn snapshot_in(&self, lang: &str) -> AppSnapshot {
        let working = self.agents.lock().unwrap().len();
        let approvals = self.approvals.pending_count();
        let words = snapshot_words(lang, &self.waiting(), self.core.start_error().is_some(), approvals, working);
        let s = self.settings.lock().unwrap().clone();
        AppSnapshot {
            version: env!("CARGO_PKG_VERSION").into(),
            engine: self.core.kind().into(),
            engine_error: self.core.start_error(),
            mcp_url: self.core.mcp_url(),
            mcp_listening: self.core.mcp_listening(),
            sessions: self.core.sessions().len(),
            tray_status: words.tray_status,
            handoff: words.handoff,
            queued: self.core.queued_handoffs(),
            license: self.license.source().into(),
            server_url: s.server_url,
            default_server_url: crate::account::DEFAULT_SERVER.into(),
            onboarded: s.onboarded,
            sign_in: self.signin.prompt(),
            sign_in_person: self.signin.person_waiting(),
            kernel_download: self.kernel_activity.current(),
            approvals,
        }
    }

    pub fn identities(&self) -> Result<Vec<IdentityView>, CmdError> {
        let ids = self.core.identities()?;
        let sessions = self.core.sessions();
        let handoff = self.core.active_handoff();
        let agents = agents_by_identity(&self.agents.lock().unwrap());
        let crashed = self.crashed.lock().unwrap().clone();
        let mut views = identity_views(Inputs { identities: &ids, sessions: &sessions, handoff: handoff.as_ref(), agents: &agents, crashed: &crashed });
        for v in &mut views {
            v.sync = self.core.sync_status(&v.id).state;
        }
        Ok(views)
    }

    /// "Open the window": during this browser's handoff it is the handoff's own action.
    pub async fn show_browser(&self, session_id: &str) -> Result<(), CmdError> {
        if self.core.active_handoff().is_some_and(|n| n.session_id == session_id) {
            self.core.handoff_clicked(session_id);
            crate::toast::hide(&self.app);
            return Ok(());
        }
        self.core.show_window(session_id).await.map_err(Into::into)
    }

    /// Follows handoffs through the core events so every end (Done in the app or the tray, the
    /// page clearing, a timeout, the agent giving up, the window closing) gets one "Handed back"
    /// notice. "The window is tucked away" is only said once the hide was seen.
    pub fn track_handoff(self: &Arc<Self>, ev: &CoreEvent) {
        let said = match ev {
            CoreEvent::HandoffStarted { notice } => {
                let agent = self.handoff_view_of(notice).agent;
                self.handoffs.lock().unwrap().started(&notice.session_id, &agent)
            }
            CoreEvent::PresenceChanged { session_id, shown, .. } => self.handoffs.lock().unwrap().presence(session_id, *shown),
            CoreEvent::SessionClosed { session_id, .. } => self.handoffs.lock().unwrap().closed(session_id),
            CoreEvent::Resync => {
                let alive: HashSet<String> = self.core.sessions().into_iter().map(|s| s.id).collect();
                self.handoffs.lock().unwrap().resync(&alive);
                None
            }
            CoreEvent::HandoffEnded { session_id, result, error } => {
                let up = self.core.sessions().iter().any(|s| &s.id == session_id && s.shown);
                match self.handoffs.lock().unwrap().ended(session_id, *result, error.clone(), up) {
                    Ended::Now(n) => Some(n),
                    Ended::Unknown => None,
                    // still up: the hide may be deferred or its event still on the way
                    Ended::Wait(id) => {
                        let (me, sid) = (self.clone(), session_id.clone());
                        tauri::async_runtime::spawn(async move {
                            tokio::time::sleep(TUCK_WAIT).await;
                            let n = me.handoffs.lock().unwrap().waited(&sid, id);
                            if let Some(n) = n {
                                let _ = me.app.emit(EV_HANDED_BACK, n.words(crate::i18n::lang()));
                            }
                        });
                        None
                    }
                }
            }
            _ => None,
        };
        if let Some(n) = said {
            let _ = self.app.emit(EV_HANDED_BACK, n.words(crate::i18n::lang()));
        }
    }

    /// Shows an error toast in the main window.
    pub fn notice_error(&self, title: &str, body: &str) {
        let _ = self.app.emit(EV_NOTICE, serde_json::json!({ "tone": "error", "title": title, "body": body }));
    }

    /// Running browsers, Needs you first.
    pub fn browsers(&self) -> Vec<BrowserView> {
        let ids = self.core.identities().unwrap_or_default();
        let handoff = self.core.active_handoff();
        let agents = agents_by_identity(&self.agents.lock().unwrap());
        let runs = self.run_keys.lock().unwrap().clone();
        browser_views(&self.core.sessions(), &ids, handoff.as_ref(), &agents, &runs)
    }

    /// The language changed: the tray and the open cards are worded anew at once, then the UI
    /// hears of it.
    pub fn language_changed(&self) {
        switch_language(self, crate::i18n::lang());
    }

    /// Pushes state to every window and refreshes the tray.
    pub fn broadcast(&self) {
        self.broadcast_snapshot(self.snapshot());
    }

    fn broadcast_snapshot(&self, snap: AppSnapshot) {
        let _ = self.app.emit(EV_STATE, &snap);
        if let Ok(ids) = self.identities() {
            let _ = self.app.emit(EV_IDENTITIES, &ids);
        }
        let browsers = self.browsers();
        let _ = self.app.emit(EV_BROWSERS, &browsers);
        crate::tray::refresh(&self.app, &snap, &browsers);
    }

    pub fn account_state(&self) -> AccountState {
        self.account.lock().unwrap().clone()
    }

    fn set_account(&self, st: AccountState) {
        *self.account.lock().unwrap() = st.clone();
        let _ = self.app.emit(EV_ACCOUNT, &st);
        self.broadcast();
    }

    fn server(&self) -> String {
        self.settings.lock().unwrap().server_url.clone()
    }

    async fn arm_license(&self, key: &str) {
        *self.signed_key.lock().unwrap() = Some(key.to_string());
        let client = self.client.clone();
        let server = self.server();
        let key = key.to_string();
        let fetch: Fetch = Arc::new(move || {
            let (c, s, k) = (client.clone(), server.clone(), key.clone());
            Box::pin(async move { c.engine_token(&s, &k).await })
        });
        self.license.set_fetch(Some(fetch)).await;
    }

    async fn disarm_license(&self) {
        *self.signed_key.lock().unwrap() = None;
        self.license.set_fetch(None).await;
    }

    /// Asks the server for the plan again, so one bought while the app runs counts at once.
    /// Does nothing when signed out or checked within `min_gap`; a failed check changes nothing.
    pub async fn check_plan(&self, min_gap: std::time::Duration) {
        let Some(key) = self.signed_key.lock().unwrap().clone() else { return };
        {
            let mut last = self.plan_checked.lock().unwrap();
            if last.is_some_and(|t| t.elapsed() < min_gap) {
                return;
            }
            *last = Some(std::time::Instant::now());
        }
        let Ok(fresh) = self.client.account(&self.server(), &key).await else { return };
        let checked = after_check(&self.account_state(), &fresh);
        if checked.new_plan {
            self.license.drop_cached().await;
        }
        if let Some(st) = checked.state {
            {
                let mut s = self.settings.lock().unwrap();
                s.account_cache = Some(fresh);
                let _ = settings::save(&self.data_dir, &s);
            }
            self.set_account(st);
        }
    }

    /// Verifies a key, stores it in the keychain and signs in.
    pub async fn sign_in(&self, raw: &str) -> Result<AccountState, CmdError> {
        let key = normalize_key(raw)?;
        let account = self.client.account(&self.server(), &key).await?;
        crate::secrets::store_key(&key).map_err(|m| CmdError::new("keychain", m))?;
        self.arm_license(&key).await;
        {
            let mut s = self.settings.lock().unwrap();
            s.account_cache = Some(account.clone());
            let _ = settings::save(&self.data_dir, &s);
        }
        let st = AccountState::In { account, offline: false };
        self.set_account(st.clone());
        self.signin.signed_in();
        Ok(st)
    }

    /// A `burrowser://signin?key=` link: checks the key with the server but stores nothing
    /// until the person confirms who they are signing in as.
    pub async fn verify_link(&self, raw: &str) -> Result<crate::account::AccountInfo, CmdError> {
        let key = normalize_key(raw)?;
        let account = self.client.account(&self.server(), &key).await?;
        *self.pending_link.lock().unwrap() = Some((key, account.clone()));
        Ok(account)
    }

    /// The person answered "Sign in as <email>?".
    pub async fn confirm_link(&self, accept: bool) -> Result<AccountState, CmdError> {
        let pending = self.pending_link.lock().unwrap().take();
        let Some((key, account)) = pending else {
            return Err(CmdError::new("not_found", tr("err.signIn.linkExpired", &[])));
        };
        if !accept {
            return Ok(self.account_state());
        }
        crate::secrets::store_key(&key).map_err(|m| CmdError::new("keychain", m))?;
        self.arm_license(&key).await;
        {
            let mut s = self.settings.lock().unwrap();
            s.account_cache = Some(account.clone());
            let _ = settings::save(&self.data_dir, &s);
        }
        let st = AccountState::In { account, offline: false };
        self.set_account(st.clone());
        self.signin.signed_in();
        Ok(st)
    }

    /// A different account server means a different account: the stored key is dropped and
    /// the license fetch is disarmed until the person signs in again against the new server.
    pub async fn change_server(&self, raw: &str) -> Result<bool, CmdError> {
        let url = settings::normalize_server(raw).map_err(|m| CmdError::new("invalid_params", m))?;
        {
            let mut s = self.settings.lock().unwrap();
            if s.server_url == url {
                return Ok(false);
            }
            s.server_url = url;
            s.account_cache = None;
            settings::save(&self.data_dir, &s).map_err(|e| CmdError::new("io", e.to_string()))?;
        }
        *self.pending_link.lock().unwrap() = None;
        crate::secrets::clear_key();
        self.disarm_license().await;
        self.set_account(AccountState::Out);
        Ok(true)
    }

    /// Restores the stored key at startup. A network failure keeps the person signed in offline.
    pub async fn restore(&self) {
        // a stored server this build refuses was reset to the default: the old key goes too
        let reset = {
            let mut s = self.settings.lock().unwrap();
            std::mem::take(&mut s.server_reset)
        };
        if reset {
            crate::secrets::clear_key();
            self.set_account(AccountState::Out);
            return;
        }
        let Some(key) = crate::secrets::load_key() else {
            self.set_account(AccountState::Out);
            return;
        };
        match self.client.account(&self.server(), &key).await {
            Ok(account) => {
                self.arm_license(&key).await;
                {
                    let mut s = self.settings.lock().unwrap();
                    s.account_cache = Some(account.clone());
                    let _ = settings::save(&self.data_dir, &s);
                }
                self.set_account(AccountState::In { account, offline: false });
                self.signin.signed_in();
            }
            Err(e) if e.code == "invalid_key" => {
                crate::secrets::clear_key();
                self.set_account(AccountState::Out);
            }
            Err(_) => {
                self.arm_license(&key).await;
                let cached = self.settings.lock().unwrap().account_cache.clone();
                // the key is kept and armed: a browser can still start once the server answers
                self.signin.signed_in();
                match cached {
                    Some(account) => self.set_account(AccountState::In { account, offline: true }),
                    None => self.set_account(AccountState::Out),
                }
            }
        }
    }

    /// Browsers that are running keep running; the next one to start asks for sign-in again.
    pub async fn sign_out(&self) -> AccountState {
        crate::secrets::clear_key();
        self.disarm_license().await;
        {
            let mut s = self.settings.lock().unwrap();
            s.account_cache = None;
            let _ = settings::save(&self.data_dir, &s);
        }
        self.set_account(AccountState::Out);
        AccountState::Out
    }
}

/// Who waits on the person, before it is put in words.
#[derive(Debug, Clone)]
pub(crate) enum Waiting {
    Nobody,
    /// `identity` is empty and `agent` None when not known.
    Handoff { notice: HandoffNotice, identity: String, agent: Option<String>, shown: bool },
    /// An agent wants a browser while nobody is signed in.
    SignIn,
}

/// The words of a snapshot.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SnapshotWords {
    pub handoff: Option<HandoffView>,
    pub tray_status: String,
}

/// The card for whoever waits, in `lang`.
fn card(lang: &str, waiting: &Waiting) -> Option<HandoffView> {
    match waiting {
        Waiting::Nobody => None,
        Waiting::SignIn => Some(crate::copy::signin_view(lang)),
        Waiting::Handoff { notice, identity, agent, shown } => {
            let agent = agent.clone().unwrap_or_else(|| crate::i18n::tr_in(lang, "handoffCard.yourAgent", &[]));
            Some(handoff_view(lang, notice, identity, &agent, *shown))
        }
    }
}

/// The handoff card and the tray status of a snapshot, in `lang`.
pub(crate) fn snapshot_words(lang: &str, waiting: &Waiting, engine_down: bool, approvals: usize, working: usize) -> SnapshotWords {
    let handoff = card(lang, waiting);
    let tray_status = if engine_down {
        crate::i18n::tr_in(lang, "tray.status.engineDown", &[])
    } else {
        tray_status(lang, handoff.is_some() || approvals > 0, working)
    };
    SnapshotWords { handoff, tray_status }
}

/// The steps of a language switch, apart so their order can be tested without a running app.
pub(crate) trait Relanguage {
    /// The tray's fixed words (and the toast window's title).
    fn relabel_tray(&self, lang: &str);
    /// The state with its words (handoff card, tray status) in `lang`.
    fn snapshot_in(&self, lang: &str) -> AppSnapshot;
    /// Sends the state to every window and the tray.
    fn push(&self, snap: AppSnapshot);
    /// Has the task list reloaded (its schedule words come from Rust).
    fn reload_tasks(&self);
    /// Tells the UI the language changed.
    fn announce(&self);
}

impl Relanguage for Shell {
    fn relabel_tray(&self, lang: &str) {
        crate::tray::relabel(&self.app, lang);
        crate::toast::relabel(&self.app, lang);
    }
    fn snapshot_in(&self, lang: &str) -> AppSnapshot {
        Shell::snapshot_in(self, lang)
    }
    fn push(&self, snap: AppSnapshot) {
        self.broadcast_snapshot(snap);
    }
    fn announce(&self) {
        let setting = self.settings.lock().unwrap().language.clone();
        let _ = self.app.emit(EV_LANGUAGE, crate::i18n::state_for(&setting));
    }
    fn reload_tasks(&self) {
        let _ = self.app.emit(crate::task_runner::EV_TASKS, serde_json::json!({ "taskId": "" }));
    }
}

/// A language switch: the tray's fixed words, then the state worded in `lang` sent right away
/// (not at the next change, so an open handoff card follows at once), then the task list, then
/// the language.
pub(crate) fn switch_language(to: &impl Relanguage, lang: &str) {
    to.relabel_tray(lang);
    to.push(to.snapshot_in(lang));
    to.reload_tasks();
    to.announce();
}

/// `burrowser://signin?key=...` -> the key.
pub fn signin_key_from_url(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw).ok()?;
    if u.scheme() != "burrowser" {
        return None;
    }
    // burrowser://signin?key=... parses "signin" as the host
    let target = u.host_str().unwrap_or_default().to_string() + u.path();
    if target.trim_matches('/') != "signin" {
        return None;
    }
    u.query_pairs().find(|(k, _)| k == "key").map(|(_, v)| v.into_owned()).filter(|k| !k.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::EngineToken;
    use std::time::Duration;

    #[test]
    fn a_stale_connect_preview_has_its_own_code_and_words() {
        use burrowser_agents::AgentError;
        let e = agent_error("en", AgentError::Changed { path: "/x/.mcp.json".into() });
        assert_eq!(e.code, PREVIEW_STALE);
        assert_eq!(e.message, "/x/.mcp.json changed after you reviewed it, so Burrowser did not touch it. Review the new preview and connect again.");
        let e = agent_error("de", AgentError::UnknownPlan);
        assert_eq!((e.code.as_str(), e.message.as_str()), (PREVIEW_STALE, "Diese Vorschau ist veraltet. Sieh sie dir noch einmal an und verbinde dann."));
        let e = agent_error("en", AgentError::NotInstalled("Codex"));
        assert_eq!((e.code.as_str(), e.message.as_str()), ("agent", "Codex is not installed."));
    }

    fn license() -> (Arc<EngineTokenCache>, Arc<SignInGate>, Arc<ShellLicense>) {
        let cache = Arc::new(EngineTokenCache::new(None, Arc::new(|| 0)));
        let c = cache.clone();
        let gate = Arc::new(SignInGate::with_check(Arc::new(move || c.source() != "none")));
        let lic = Arc::new(ShellLicense(cache.clone(), gate.clone()));
        (cache, gate, lic)
    }

    #[test]
    fn the_snapshot_carries_the_build_default_server() {
        let snap = AppSnapshot {
            version: "0".into(),
            engine: "preview".into(),
            engine_error: None,
            mcp_url: String::new(),
            mcp_listening: false,
            sessions: 0,
            handoff: None,
            queued: 0,
            license: "none".into(),
            server_url: "https://own.example".into(),
            default_server_url: crate::account::DEFAULT_SERVER.into(),
            onboarded: true,
            tray_status: String::new(),
            sign_in: None,
            sign_in_person: false,
            kernel_download: None,
            approvals: 0,
        };
        let v = serde_json::to_value(&snap).unwrap();
        assert_eq!(v["defaultServerUrl"], crate::account::DEFAULT_SERVER);
        assert_eq!(v["serverUrl"], "https://own.example");
    }

    fn fetch() -> Fetch {
        Arc::new(|| Box::pin(async { Ok(EngineToken { token: "tk".into(), expires_at: 99_999 }) }))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_signed_out_license_request_waits_for_sign_in_then_goes_on() {
        let (cache, gate, lic) = license();
        let (l1, l2) = (lic.clone(), lic.clone());
        let a = tokio::spawn(async move { l1.token().await });
        let b = tokio::spawn(async move { l2.token().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(gate.prompt(), Some(Prompt::Agent), "one prompt for both");
        assert!(!a.is_finished() && !b.is_finished());
        // the order sign-in uses: arm the license, then let the waiters go
        cache.set_fetch(Some(fetch())).await;
        gate.signed_in();
        assert_eq!(a.await.unwrap().unwrap(), "tk");
        assert_eq!(b.await.unwrap().unwrap(), "tk");
        assert_eq!(gate.prompt(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_sign_out_that_lands_after_a_sign_in_still_prompts() {
        // sign_in armed the license and released waiters, then a racing sign_out disarmed it:
        // the gate follows the license, so the next request is prompted rather than failed
        let (cache, gate, lic) = license();
        cache.set_fetch(Some(fetch())).await;
        gate.signed_in();
        cache.set_fetch(None).await;
        let l = lic.clone();
        let t = tokio::spawn(async move { l.token().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(gate.prompt(), Some(Prompt::Agent));
        cache.set_fetch(Some(fetch())).await;
        gate.signed_in();
        assert_eq!(t.await.unwrap().unwrap(), "tk");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_dismissed_sign_in_fails_the_request_with_a_clear_error() {
        let (_cache, gate, lic) = license();
        let l = lic.clone();
        let t = tokio::spawn(async move { l.token().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        gate.dismiss();
        let e = t.await.unwrap().unwrap_err();
        assert_eq!(e.code, SIGN_IN_REQUIRED);
        assert_eq!(e.message, NOT_SIGNED_IN);
    }

    #[tokio::test]
    async fn signed_in_or_dev_license_never_waits() {
        let (cache, gate, lic) = license();
        cache.set_fetch(Some(fetch())).await;
        gate.signed_in();
        assert_eq!(lic.token().await.unwrap(), "tk");
        let env = ShellLicense(Arc::new(EngineTokenCache::new(Some("dev".into()), Arc::new(|| 0))), Arc::new(SignInGate::new()));
        assert_eq!(env.token().await.unwrap(), "dev");
        assert_eq!(env.1.prompt(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn after_sign_out_the_next_request_asks_again() {
        let (cache, gate, lic) = license();
        cache.set_fetch(Some(fetch())).await;
        gate.signed_in();
        assert_eq!(lic.token().await.unwrap(), "tk");
        cache.set_fetch(None).await;
        let l = lic.clone();
        let t = tokio::spawn(async move { l.token().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(gate.prompt(), Some(Prompt::Agent));
        gate.dismiss();
        assert!(t.await.unwrap().is_err());
    }

    /// Stands in for the app: records what a language switch does, in order.
    #[derive(Default)]
    struct Recorder {
        log: Mutex<Vec<String>>,
        pushed: Mutex<Vec<AppSnapshot>>,
    }

    impl Relanguage for Recorder {
        fn relabel_tray(&self, lang: &str) {
            self.log.lock().unwrap().push(format!("tray:{lang}"));
        }
        fn snapshot_in(&self, lang: &str) -> AppSnapshot {
            let words = snapshot_words(lang, &login_waiting(), false, 0, 0);
            AppSnapshot {
                version: "0".into(),
                engine: "preview".into(),
                engine_error: None,
                mcp_url: String::new(),
                mcp_listening: false,
                sessions: 1,
                tray_status: words.tray_status,
                handoff: words.handoff,
                queued: 0,
                license: "none".into(),
                server_url: String::new(),
                default_server_url: String::new(),
                onboarded: true,
                sign_in: None,
                sign_in_person: false,
                kernel_download: None,
                approvals: 0,
            }
        }
        fn push(&self, snap: AppSnapshot) {
            self.log.lock().unwrap().push("state".into());
            self.pushed.lock().unwrap().push(snap);
        }
        fn reload_tasks(&self) {
            self.log.lock().unwrap().push("tasks".into());
        }
        fn announce(&self) {
            self.log.lock().unwrap().push("language".into());
        }
    }

    fn login_waiting() -> Waiting {
        let notice = HandoffNotice {
            session_id: "s1".into(),
            identity: "id-work".into(),
            identity_name: "Work".into(),
            kind: crate::core_api::HandoffKind::Login,
            host: "www.linkedin.com".into(),
            note: None,
        };
        Waiting::Handoff { notice, identity: "Work".into(), agent: Some("Claude Code".into()), shown: false }
    }

    #[test]
    fn set_language_reemits_snapshot() {
        let r = Recorder::default();
        switch_language(&r, "de");
        // the state goes out right away, worded in the new language, before the UI hears of it
        assert_eq!(*r.log.lock().unwrap(), ["tray:de", "state", "tasks", "language"]);
        let snap = r.pushed.lock().unwrap().pop().unwrap();
        let english = snapshot_words("en", &login_waiting(), false, 0, 0);
        // de.json holds these two keys, so the German words differ from the English ones
        let card = snap.handoff.unwrap();
        assert_eq!(card.title, crate::i18n::tr_in("de", "handoffCard.login.title", &[("site", "linkedin.com")]));
        assert_ne!(card.title, english.handoff.unwrap().title);
        assert_eq!(snap.tray_status, crate::i18n::tr_in("de", "tray.status.needsYou", &[]));
        assert_ne!(snap.tray_status, english.tray_status);
    }

    #[test]
    fn unknown_profile_and_agent_are_not_named() {
        let notice = HandoffNotice {
            session_id: "s1".into(),
            identity: String::new(),
            identity_name: String::new(),
            kind: crate::core_api::HandoffKind::Login,
            host: "x.com".into(),
            note: None,
        };
        let w = Waiting::Handoff { notice, identity: String::new(), agent: None, shown: false };
        let card = snapshot_words("en", &w, false, 0, 0).handoff.unwrap();
        assert_eq!(card.identity, "");
        assert_eq!(card.agent, "Your agent");
        assert_eq!(snapshot_words("en", &Waiting::Nobody, true, 0, 0), SnapshotWords { handoff: None, tray_status: "Burrowser: the browser engine didn't start".into() });
    }

    #[test]
    fn reads_the_key_from_a_signin_link() {
        assert_eq!(signin_key_from_url("burrowser://signin?key=bk_live_abc").as_deref(), Some("bk_live_abc"));
        assert_eq!(signin_key_from_url("burrowser://signin/?key=bk%5Flive").as_deref(), Some("bk_live"));
        assert_eq!(signin_key_from_url("burrowser://other?key=x"), None);
        assert_eq!(signin_key_from_url("https://signin?key=x"), None);
        assert_eq!(signin_key_from_url("burrowser://signin"), None);
    }
}

//! `Core`: the API the Burrowser shell codes against. Owns identities, browser sessions,
//! presence, the handoff queue and the MCP server.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use serde_json::json;
use tokio::sync::{broadcast, mpsc};

use crate::cdp::screencast::{self, CaptureFn};
use crate::cdp::{CdpConnection, CdpPage, CdpSend, CdpSession, LiveView, LiveViewOptions};
use base64::Engine;
use crate::detectors::classify;
use crate::downloads::{DownloadDirFn, DownloadMailboxes, DownloadTracker, DownloadUser};
use crate::debounce;
use crate::engine::kernel::{default_kernel_path, kernel_status, version_from_product, KernelCache, KERNEL_ENV};
use crate::engine::kernel_manager::{KernelLease, KernelManager, LaunchOutcome, FIRST_INSTALL_WAIT};
use crate::engine::kernels::KernelError;
use crate::engine::launcher::{self, KernelProcess, LaunchSpec};
use crate::engine::devices::{DeviceOrigin, DeviceSources};
use crate::engine::kernel_manager::MIN_KERNEL_MAJOR;
use crate::engine::persona::{device_allowed, device_choices_for, host_persona, persona_for_device, persona_summary, HostFacts, HostOs, StoredPersona};
use crate::engine::persona_v2::{kernel_supports_android, normalize_kernel_version, PersonaV2};
use crate::engine::geo;
use crate::engine::profiles::{dir_size, normalize_proxy, now_ms, proxy_secret_key, Profiles};
use crate::error::{CoreError, Result};
use crate::handoff::{HandoffCoordinator, HandoffDeps, HandoffReason, ProbeFn};
use crate::license::LicenseProvider;
use crate::secrets::{MemorySecretStore, SecretStore};
use crate::sites::group_sites;
use crate::mcp::{
    self, CloseOutcome, McpCaller, McpHandoff, McpIdentity, McpPage, McpServerHandle, McpServerOptions, McpSession, McpSessions,
    RunTokens,
};
use crate::presence::{CdpPresenceDriver, Presence, PresenceController, PresenceDriver, PresenceOptions, UserInputSource};
use crate::types::{
    CoreEvent, Device, DownloadState, ExitGeo, GeoSource, HandoffKind, HandoffNotice, HandoffResult, IdentityDetail, IdentityInfo, KernelStatus,
    LogLevel, Notifier, OpenedBy, PersonaSummary, ProfileInit, ProxyConfig, ProxyFailure, ProxySummary, ProxyTestResult, SessionInfo,
};

mod sync;

pub struct CoreConfig {
    /// A fixed kernel (a development build). Overridden by env `BURROWSER_KERNEL`; when both
    /// are unset, `kernels` picks the kernel for each launch.
    pub kernel_path: Option<PathBuf>,
    /// Managed kernels (downloaded, updated, with fallback). Without it and without a fixed
    /// kernel, the development default path is used.
    pub kernels: Option<Arc<KernelManager>>,
    pub profiles_dir: PathBuf,
    pub extra_args: Vec<String>,
    pub mcp_port: u16,
    pub mcp_token: String,
    pub license: Arc<dyn LicenseProvider>,
    /// Secrets kept outside identity files (the shell passes its keychain store): proxy
    /// passwords, under `proxy:<identity id>`.
    pub secrets: Arc<dyn SecretStore>,
    /// Geo endpoints for "Test proxy" and for each launch's exit, tried in order (see
    /// `engine::geo`). Empty: launches without a proxy use this computer's settings, and
    /// launches with one are refused.
    pub geo_endpoints: Vec<String>,
    /// Where the devices of new profiles come from: the device library (the shell sets it up
    /// with the account's key) and the built-in table. Default: built-in only.
    pub devices: Arc<DeviceSources>,
    /// Answers `permission_prompt` calls of conversation runs. Default: denies everything.
    pub approvals: Arc<dyn mcp::McpApprovals>,
    /// Where browsers save downloads, by the run key of their latest user (see
    /// `downloads`). None: downloads are left to the browser's own settings.
    pub download_dir: Option<DownloadDirFn>,
    /// The account's cloud, for profiles the person syncs. None: sync is not available.
    pub sync: Option<Arc<dyn crate::engine::cloud::SyncRemote>>,
}

impl CoreConfig {
    /// Defaults: kernel from env/dev path, profiles in ~/.burrowser/profiles, MCP port 47800.
    pub fn new(mcp_token: String, license: Arc<dyn LicenseProvider>) -> Self {
        CoreConfig {
            kernel_path: None,
            kernels: None,
            profiles_dir: default_profiles_dir(),
            extra_args: vec![],
            mcp_port: mcp::DEFAULT_MCP_PORT,
            mcp_token,
            license,
            secrets: Arc::new(MemorySecretStore::default()),
            geo_endpoints: crate::engine::geo::default_geo_endpoints(),
            devices: Arc::new(DeviceSources::default()),
            approvals: Arc::new(mcp::DenyAllApprovals),
            download_dir: None,
            sync: None,
        }
    }
}

pub fn default_profiles_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".burrowser").join("profiles")
}

struct Session {
    id: String,
    identity_id: String,
    identity_name: String,
    page: Arc<CdpPage>,
    conn: Arc<CdpConnection>,
    kernel: KernelProcess,
    /// The managed kernel this browser runs on, held until the process is gone so the kernel
    /// is neither deleted nor replaced under it.
    kernel_lease: Mutex<Option<KernelLease>>,
    opened_by: OpenedBy,
    /// Agents using a browser the person opened.
    in_use_by: Mutex<UseMarks>,
    /// Conversation runs that opened or used it (run keys), oldest first.
    runs: Mutex<Vec<String>>,
    /// Where its downloads go (None without `CoreConfig::download_dir`).
    downloads: Option<Arc<DownloadTracker>>,
    /// A failure to set the downloads folder was logged (once per browser).
    download_warned: std::sync::atomic::AtomicBool,
    started_at: i64,
    /// Triggers a (debounced) SessionUpdated.
    dirty: mpsc::UnboundedSender<()>,
}

impl Session {
    fn alive(&self) -> bool {
        self.kernel.is_alive() && !self.conn.is_closed() && self.page.gone().is_none()
    }
}

struct Inner {
    cfg: CoreConfig,
    profiles: Profiles,
    presence: Arc<PresenceController>,
    handoff: HandoffCoordinator,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Serializes identity lookup and creation (fast, file system only).
    resolve_lock: Mutex<()>,
    /// Browsers no longer listed in `sessions` whose process may still be writing to the
    /// profile: session id to identity id.
    leaving: Mutex<HashMap<String, String>>,
    /// One lock per profile that syncs (see `sync`).
    sync_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes read-modify-write of the sync states.
    sync_writes: Mutex<()>,
    /// Profiles with a transfer running.
    syncing: Mutex<std::collections::HashSet<String>>,
    runtime: tokio::runtime::Handle,
    /// One lock per identity id, held from lookup to a running session (license, launch,
    /// attach) and by delete; different identities open in parallel.
    open_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    events: broadcast::Sender<CoreEvent>,
    mcp: Mutex<Option<McpServerHandle>>,
    mcp_port: Mutex<u16>,
    /// Tokens of conversation runs, each limited to some identities.
    run_tokens: Arc<RunTokens>,
    /// The startup sweep of interrupted clears; shutdown waits for it so it never runs late.
    startup_sweep: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Finished downloads of agents (runs and the main token), by caller key, until their next
    /// tool result says where they went. Oldest caller first.
    caller_downloads: DownloadMailboxes,
}

/// Cheap to clone.
#[derive(Clone)]
pub struct Core {
    inner: Arc<Inner>,
}

/// Emits PresenceChanged after the kernel accepted a presence change.
struct EventingDriver {
    inner: CdpPresenceDriver,
    core: Weak<Inner>,
}

#[async_trait]
impl PresenceDriver for EventingDriver {
    async fn set(&self, session_id: &str, window_id: i64, presence: Presence) -> Result<()> {
        self.inner.set(session_id, window_id, presence).await?;
        if let Some(c) = self.core.upgrade() {
            let (identity, identity_name) = c.identity_of(session_id).unwrap_or_default();
            c.emit(CoreEvent::PresenceChanged {
                session_id: session_id.into(),
                identity,
                identity_name,
                shown: presence == Presence::Shown,
            });
            c.touch_session(session_id);
        }
        Ok(())
    }
}

impl Inner {
    fn emit(&self, e: CoreEvent) {
        let _ = self.events.send(e);
    }

    fn log(&self, level: LogLevel, message: impl Into<String>) {
        self.emit(CoreEvent::Log { level, message: message.into() });
    }

    fn session(&self, id: &str) -> Result<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned().ok_or_else(|| CoreError::UnknownSession(id.to_string()))
    }

    fn info(&self, s: &Session) -> SessionInfo {
        SessionInfo {
            id: s.id.clone(),
            identity: s.identity_id.clone(),
            identity_name: s.identity_name.clone(),
            shown: self.presence.current(&s.id).map(|p| p == Presence::Shown).unwrap_or(false),
            url: s.page.last_url(),
            title: s.page.last_title(),
            opened_by: s.opened_by.clone(),
            in_use_by: s.in_use_by.lock().unwrap().current(),
            needs_you: self.handoff.needs_you(&s.id),
            started_at: s.started_at,
            runs: s.runs.lock().unwrap().clone(),
        }
    }

    /// The caller with this key no longer uses this (person-opened) browser; other agents'
    /// marks stay.
    fn release_agent(&self, session_id: &str, key: &str) {
        let Ok(s) = self.session(session_id) else { return };
        let changed = s.in_use_by.lock().unwrap().remove(key);
        if changed {
            self.touch_session(session_id);
        }
    }

    /// Identity id and name of a running session.
    fn identity_of(&self, session_id: &str) -> Option<(String, String)> {
        self.sessions.lock().unwrap().get(session_id).map(|s| (s.identity_id.clone(), s.identity_name.clone()))
    }

    /// Something shown in SessionInfo may have changed.
    fn touch_session(&self, id: &str) {
        if let Some(s) = self.sessions.lock().unwrap().get(id) {
            let _ = s.dirty.send(());
        }
    }

    /// The kernel every launch uses when it is not managed: env `BURROWSER_KERNEL`, then the
    /// configured path, then (without managed kernels) the development default.
    fn fixed_kernel(&self) -> Option<PathBuf> {
        if let Some(e) = std::env::var(KERNEL_ENV).ok().filter(|e| !e.trim().is_empty()) {
            return Some(PathBuf::from(e.trim()));
        }
        if let Some(p) = &self.cfg.kernel_path {
            return Some(p.clone());
        }
        self.cfg.kernels.is_none().then(default_kernel_path)
    }

    /// The managed kernels, unless a fixed kernel overrides them.
    fn managed(&self) -> Option<Arc<KernelManager>> {
        self.fixed_kernel().is_none().then(|| self.cfg.kernels.clone()).flatten()
    }

    /// The browser of `s` is gone: let go of its kernel and delete kernels nobody keeps now.
    fn release_kernel(&self, s: &Session) {
        self.leaving.lock().unwrap().remove(&s.id);
        let lease = s.kernel_lease.lock().unwrap().take();
        if lease.is_some() {
            drop(lease);
            self.cleanup_kernels();
        }
    }

    /// Deletes managed kernels no longer kept, off the async threads.
    fn cleanup_kernels(&self) {
        let Some(m) = self.managed() else { return };
        let events = self.events.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = m.cleanup() {
                let _ = events.send(CoreEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("could not delete old browser engines: {e}"),
                });
            }
        });
    }

    fn kernel_cache_file(&self) -> PathBuf {
        let root = self.cfg.profiles_dir.parent().map(PathBuf::from).unwrap_or_else(|| self.cfg.profiles_dir.clone());
        root.join("kernel.json")
    }

    /// Forgets a session (closed by us, or gone by itself). Returns false if already gone.
    fn forget(&self, id: &str, crashed: bool) -> bool {
        let removed = {
            let mut sessions = self.sessions.lock().unwrap();
            let removed = sessions.remove(id);
            if let Some(s) = &removed {
                self.leaving.lock().unwrap().insert(id.to_string(), s.identity_id.clone());
            }
            removed
        };
        self.presence.unregister(id);
        if let Some(s) = &removed {
            self.emit(CoreEvent::SessionClosed {
                session_id: id.to_string(),
                identity: s.identity_id.clone(),
                identity_name: s.identity_name.clone(),
                crashed,
            });
        }
        removed.is_some()
    }

    /// The profile's browser is open, or its process has not finished exiting.
    fn running(&self, identity_id: &str) -> bool {
        let sessions = self.sessions.lock().unwrap();
        sessions.values().any(|s| s.identity_id == identity_id) || self.leaving.lock().unwrap().values().any(|i| i == identity_id)
    }

    fn open_lock(&self, identity_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.open_locks.lock().unwrap().entry(identity_id.to_string()).or_default().clone()
    }

    /// `user` is the browser's latest user: its downloads go to its folder from now on. A
    /// browser that does not take the folder keeps working; the first failure is logged.
    async fn use_downloads(&self, s: &Session, user: DownloadUser) {
        let Some(t) = &s.downloads else { return };
        let r = match tokio::time::timeout(DOWNLOAD_DIR_WAIT, t.used_by(user)).await {
            Ok(r) => r,
            Err(_) => Err(CoreError::Other("the browser did not answer".into())),
        };
        if let Err(e) = r {
            if !s.download_warned.swap(true, std::sync::atomic::Ordering::SeqCst) {
                self.log(LogLevel::Warn, format!("could not set where the browser of {} saves downloads: {e}", s.identity_name));
            }
        }
    }

    /// A download of browser `session_id` ended.
    fn download_ended(&self, session_id: &str, user: DownloadUser, path: PathBuf, state: DownloadState) {
        if state == DownloadState::Completed {
            self.caller_downloads.deliver(&user, path.clone());
        }
        self.emit(CoreEvent::Download { session_id: session_id.to_string(), run: user.run().map(str::to_string), path, state });
    }
}

/// How long a tool call waits for the browser to take a new downloads folder.
const DOWNLOAD_DIR_WAIT: Duration = Duration::from_secs(3);


impl Core {
    /// Builds the core and starts the MCP server on 127.0.0.1:`mcp_port`.
    pub async fn start(cfg: CoreConfig, notifier: Arc<dyn Notifier>) -> Result<Core> {
        let core = Self::build(cfg, notifier);
        // before anything can open a browser or sync a profile
        #[cfg(not(unix))]
        core.close_left_running().await;
        let mut opts = McpServerOptions::new(
            core.inner.cfg.mcp_port,
            core.inner.cfg.mcp_token.clone(),
            Arc::new(CoreSessions(Arc::downgrade(&core.inner))),
            Arc::new(CoreHandoff(core.inner.handoff.clone(), Arc::downgrade(&core.inner))),
        );
        opts.run_tokens = core.inner.run_tokens.clone();
        opts.approvals = core.inner.cfg.approvals.clone();
        let weak = Arc::downgrade(&core.inner);
        opts.on_warning = Some(Arc::new(move |m: String| {
            if let Some(i) = weak.upgrade() {
                i.log(LogLevel::Warn, m);
            }
        }));
        let handle = mcp::start_mcp_server(opts).await?;
        *core.inner.mcp_port.lock().unwrap() = handle.port;
        *core.inner.mcp.lock().unwrap() = Some(handle);
        core.resume_sync();
        let c = core.clone();
        let sweep = tokio::spawn(async move { c.sweep_clear_leftovers(None).await });
        *core.inner.startup_sweep.lock().unwrap() = Some(sweep);
        Ok(core)
    }

    /// Closes browsers a crashed or killed app left behind. On macOS and Linux they end by
    /// themselves when the debugging pipe closes.
    #[cfg(not(unix))]
    async fn close_left_running(&self) {
        let list = self.inner.profiles.list().unwrap_or_default();
        let closing = list.into_iter().map(|i| {
            let dir = self.inner.profiles.user_data_dir(&i.id);
            async move { crate::engine::launcher::close_left_running(&dir).await.then_some(i.name) }
        });
        for name in futures_util::future::join_all(closing).await.into_iter().flatten() {
            self.inner.log(LogLevel::Warn, format!("closed the browser of {name}, left running when the app ended unexpectedly"));
        }
    }

    fn build(cfg: CoreConfig, notifier: Arc<dyn Notifier>) -> Core {
        let (events, _) = broadcast::channel(256);
        let inner = Arc::new_cyclic(|weak: &Weak<Inner>| {
            let w = weak.clone();
            let driver = CdpPresenceDriver::new(move |id: &str| {
                let c = w.upgrade()?;
                let s = c.session(id).ok().filter(|s| s.alive())?;
                Some(Arc::new(CdpSession::browser(s.conn.clone())) as Arc<dyn CdpSend>)
            });
            let opts = PresenceOptions { input: Some(Arc::new(CoreInput(weak.clone()))), ..Default::default() };
            let presence = Arc::new(PresenceController::with_options(
                Arc::new(EventingDriver { inner: driver, core: weak.clone() }),
                opts,
            ));

            let w = weak.clone();
            let probe: ProbeFn = Arc::new(move |id: String| {
                let w = w.clone();
                async move {
                    let c = w.upgrade().ok_or_else(|| CoreError::UnknownSession(id.clone()))?;
                    let page = c.session(&id)?.page.clone();
                    // Login alone does not keep a handoff open.
                    Ok(classify(&page.snapshot().await?).filter(|k| *k != HandoffKind::Login))
                }
                .boxed()
            });
            let w = weak.clone();
            let is_alive = Arc::new(move |id: &str| {
                w.upgrade().and_then(|c| c.session(id).ok()).map(|s| s.alive()).unwrap_or(false)
            });
            let mut deps = HandoffDeps::new(presence.clone(), notifier, probe, is_alive);
            let ev = events.clone();
            let w = weak.clone();
            deps.identity_of = Some(Arc::new(move |sid: &str| w.upgrade()?.identity_of(sid)));
            let w = weak.clone();
            deps.on_event = Some(Arc::new(move |e| {
                let sid = match &e {
                    CoreEvent::HandoffStarted { notice } => Some(notice.session_id.clone()),
                    CoreEvent::HandoffEnded { session_id, .. } => Some(session_id.clone()),
                    _ => None,
                };
                let _ = ev.send(e);
                if let (Some(sid), Some(c)) = (sid, w.upgrade()) {
                    c.touch_session(&sid);
                }
            }));
            Inner {
                profiles: Profiles::new(cfg.profiles_dir.clone()),
                cfg,
                presence,
                handoff: HandoffCoordinator::new(deps),
                sessions: Mutex::new(HashMap::new()),
                leaving: Mutex::new(HashMap::new()),
                sync_locks: Mutex::new(HashMap::new()),
                sync_writes: Mutex::new(()),
                syncing: Mutex::new(Default::default()),
                runtime: tokio::runtime::Handle::current(),
                resolve_lock: Mutex::new(()),
                open_locks: Mutex::new(HashMap::new()),
                events,
                mcp: Mutex::new(None),
                mcp_port: Mutex::new(0),
                run_tokens: Arc::new(RunTokens::default()),
                startup_sweep: Mutex::new(None),
                caller_downloads: DownloadMailboxes::default(),
            }
        });
        Core { inner }
    }

    /// Stops the MCP server and closes every browser.
    pub async fn shutdown(&self) {
        self.inner.run_tokens.revoke_all();
        let handle = self.inner.mcp.lock().unwrap().take();
        if let Some(h) = handle {
            h.close().await;
        }
        let ids: Vec<String> = self.inner.sessions.lock().unwrap().keys().cloned().collect();
        futures_util::future::join_all(ids.iter().map(|id| self.close_identity(id))).await;
        let sweep = self.inner.startup_sweep.lock().unwrap().take();
        if let Some(h) = sweep {
            // file system work only; bounded so quit cannot hang on a slow disk
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), h).await;
        }
    }

    /// Whether the MCP server is serving.
    pub fn mcp_listening(&self) -> bool {
        self.inner.mcp.lock().unwrap().is_some()
    }

    pub fn mcp_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", *self.inner.mcp_port.lock().unwrap())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.inner.events.subscribe()
    }

    pub fn identities(&self) -> Result<Vec<IdentityInfo>> {
        self.inner.profiles.list()
    }

    /// A name alone (`"Work"`) gives default settings; a [`ProfileInit`] sets the device,
    /// proxy (password to the secret store), start page and groups in one step. Nothing is
    /// created when any of them is refused. The fingerprint (persona.json version 2) is made
    /// here, from the device library for a Windows PC or an Android phone when it answers.
    pub async fn create_identity(&self, init: impl Into<ProfileInit>) -> Result<IdentityInfo> {
        let init = init.into();
        self.inner.profiles.validate_init(&init)?;
        let persona = self.new_persona(init.device, init.name.trim()).await?;
        self.inner.profiles.create_with_persona(init, self.inner.cfg.secrets.as_ref(), Some(&StoredPersona::V2(Box::new(persona))))
    }

    /// Imports a profile file (`.fpprofile`): a new profile with the file's fingerprint, settings
    /// and browser data. A refused file leaves nothing behind.
    pub async fn import_identity(&self, path: &std::path::Path) -> Result<IdentityInfo> {
        self.create_from_file(path, |_| Ok(())).await
    }

    /// `finish` runs on the new profile's directory before the profile appears.
    async fn create_from_file(&self, path: &std::path::Path, finish: impl FnOnce(&std::path::Path) -> Result<()> + Send + 'static) -> Result<IdentityInfo> {
        let (imported, persona, mut archive) = self.read_profile_file(path).await?;
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            inner.profiles.create_imported(imported.init, inner.cfg.secrets.as_ref(), &persona, |dir| {
                crate::engine::import::unpack_profile_data(&mut archive, dir, crate::engine::import::MAX_UNPACKED)?;
                finish(dir)
            })
        })
        .await
        .map_err(|e| CoreError::Other(e.to_string()))?
    }

    /// Reads a profile file's settings and the persona it gets on this computer. Refused when this
    /// computer cannot present its device.
    async fn read_profile_file(&self, path: &std::path::Path) -> Result<sync::ReadProfile> {
        let version = self.kernel_version();
        let kernel = version.clone().unwrap_or_else(|| MIN_KERNEL_MAJOR.to_string());
        let path = path.to_path_buf();
        let (imported, archive) = tokio::task::spawn_blocking(move || crate::engine::import::open_profile_file(&path, &kernel))
            .await
            .map_err(|e| CoreError::Other(e.to_string()))??;
        device_allowed(imported.init.device, HostOs::current(), kernel_supports_android(version.as_deref()))?;
        let name = &imported.init.name;
        let (persona, moved) = imported.stored_persona().settled_on(imported.init.device, HostOs::current());
        if moved {
            self.inner.log(LogLevel::Info, format!("{name} is \"Same as this computer\", so it now has this computer's system and hardware"));
        }
        for w in &imported.warnings {
            self.inner.log(LogLevel::Info, format!("imported {name}: {w}"));
        }
        Ok((imported, persona, archive))
    }

    /// Writes the profile to one file (`.fpprofile`) that `import_identity` reads: fingerprint,
    /// settings (the proxy password included), browser data and passkeys. Refused while the
    /// profile is open.
    pub async fn export_identity(&self, id: &str, out: &std::path::Path) -> Result<()> {
        let lock = self.inner.open_lock(id);
        let _held = lock.try_lock().map_err(|_| CoreError::IdentityInUse(id.to_string()))?;
        self.pack_closed(id, out).await
    }

    /// Packs a profile whose open lock the caller holds.
    async fn pack_closed(&self, id: &str, out: &std::path::Path) -> Result<()> {
        let info = self.inner.profiles.get(id)?;
        if self.inner.running(id) {
            return Err(CoreError::IdentityInUse(id.to_string()));
        }
        let major = chrome_major(self.kernel_version().as_deref()).unwrap_or(MIN_KERNEL_MAJOR as u32);
        let (inner, out) = (self.inner.clone(), out.to_path_buf());
        tokio::task::spawn_blocking(move || {
            let id = info.id.as_str();
            let persona = inner.profiles.persona_or_host(id, major)?;
            let settings = crate::engine::export::ExportedSettings {
                groups: info.groups.clone(),
                device: inner.profiles.device(id)?,
                proxy: inner.profiles.launch_proxy_config(id, inner.cfg.secrets.as_ref())?,
                start_url: inner.profiles.settings(id)?.1,
                name: info.name.clone(),
                persona,
            };
            crate::engine::export::write_profile_file(&inner.profiles.dir(id), &settings, &out)
        })
        .await
        .map_err(|e| CoreError::Other(e.to_string()))?
    }

    /// The devices a new profile can be: this computer, a Windows PC and a Mac always; an
    /// Android phone when the browser engine has the mobile patches.
    pub fn device_choices(&self) -> Vec<Device> {
        device_choices_for(HostOs::current(), kernel_supports_android(self.kernel_version().as_deref()))
    }

    /// The version new personas are made against: the active kernel's when known; with
    /// managed kernels not installed yet, the lowest one Burrowser installs.
    fn kernel_version(&self) -> Option<String> {
        match self.inner.managed() {
            Some(m) => Some(m.active().map(|k| k.version).unwrap_or_else(|| MIN_KERNEL_MAJOR.to_string())),
            None => self.kernel_status().version,
        }
    }

    /// A new version 2 persona for `device`; `name` is the profile's, for the log.
    async fn new_persona(&self, device: Device, name: &str) -> Result<PersonaV2> {
        let version = self.kernel_version();
        device_allowed(device, HostOs::current(), kernel_supports_android(version.as_deref()))?;
        let major = chrome_major(version.as_deref()).unwrap_or(MIN_KERNEL_MAJOR as u32);
        let (persona, library_error) = persona_for_device(device, HostOs::current(), major, &self.inner.cfg.devices).await?;
        // Every fallback is logged with its reason (the library's message; never the key).
        let why = || library_error.as_ref().map_or_else(|| "no device library is set up".to_string(), |e| e.to_string());
        match persona.device_origin {
            Some(DeviceOrigin::Generated) => self.inner.log(
                LogLevel::Warn,
                format!("made a generated Windows PC for {name}, because no real one could be had ({}; Burrowser has no built-in Windows PCs)", why()),
            ),
            Some(DeviceOrigin::BuiltIn) => self.inner.log(LogLevel::Info, format!("used a built-in {} for {name} ({})", device.label(), why())),
            _ => {}
        }
        Ok(persona)
    }

    /// Replaces the identity's groups; returns the identity as stored.
    pub fn set_groups(&self, id: &str, groups: &[String]) -> Result<IdentityInfo> {
        self.inner.profiles.set_groups(id, groups)?;
        self.sync_changed(id);
        self.inner.profiles.get(id)
    }

    /// Every group in use, sorted by name.
    pub fn groups(&self) -> Result<Vec<String>> {
        Ok(crate::engine::profiles::all_groups(&self.inner.profiles.list()?))
    }

    /// Lets the MCP server accept `token` for one conversation run, limited to these identity
    /// ids, until [`Core::revoke_run_token`].
    pub fn register_run_token(&self, token: &str, identity_ids: Vec<String>) {
        self.inner.run_tokens.register(token, identity_ids);
    }

    pub fn revoke_run_token(&self, token: &str) {
        self.inner.run_tokens.revoke(token);
    }

    pub fn revoke_all_run_tokens(&self) {
        self.inner.run_tokens.revoke_all();
    }

    pub fn rename_identity(&self, id: &str, name: &str) -> Result<()> {
        self.inner.profiles.rename(id, name)?;
        self.sync_changed(id);
        Ok(())
    }

    /// Refused while the identity is open or opening.
    pub fn delete_identity(&self, id: &str) -> Result<()> {
        let lock = self.inner.open_lock(id);
        let _held = lock.try_lock().map_err(|_| CoreError::IdentityInUse(id.to_string()))?;
        if self.inner.sessions.lock().unwrap().values().any(|s| s.identity_id == id) {
            return Err(CoreError::IdentityInUse(id.to_string()));
        }
        self.inner.profiles.delete(id)?;
        // The identity is gone either way; a password left behind is only unreachable.
        let _ = self.inner.cfg.secrets.delete(&proxy_secret_key(id));
        Ok(())
    }

    /// "New fingerprint": replaces an identity's persona with a new version 2 one for the
    /// device it has (a version 1 profile becomes version 2 here and only here), for example
    /// after `CoreError::CorruptPersona`. Refused while the identity is open or opening.
    pub async fn regenerate_persona(&self, id: &str) -> Result<()> {
        let lock = self.inner.open_lock(id);
        let _held = lock.try_lock().map_err(|_| CoreError::IdentityInUse(id.to_string()))?;
        if self.inner.sessions.lock().unwrap().values().any(|s| s.identity_id == id) {
            return Err(CoreError::IdentityInUse(id.to_string()));
        }
        let info = self.inner.profiles.get(id)?;
        let device = self.inner.profiles.device(id)?;
        let persona = self.new_persona(device, &info.name).await?;
        StoredPersona::V2(Box::new(persona)).write(&self.inner.profiles.persona_path(id))?;
        self.sync_changed(id);
        Ok(())
    }

    /// Everything the identity page shows. Sites come from the running browser
    /// (`Storage.getCookies` on the browser target, values never read); when the identity is not
    /// running they are empty and `sites_known` is false.
    pub async fn identity_detail(&self, id: &str) -> Result<IdentityDetail> {
        let inner = &self.inner;
        let info = inner.profiles.get(id)?;
        let (proxy, start_url) = inner.profiles.settings(id)?;
        let proxy = proxy.map(|p| {
            // An unreadable store is reported as such, never as "no password".
            let saved = if p.username.is_some() { inner.cfg.secrets.get(&proxy_secret_key(id)).map(|v| v.is_some()) } else { Ok(false) };
            ProxySummary {
                has_password: matches!(saved, Ok(true)),
                password_unreadable: saved.is_err(),
                scheme: p.scheme,
                host: p.host,
                port: p.port,
                username: p.username,
            }
        });
        let status = self.kernel_status();
        let major = chrome_major(self.kernel_version().as_deref());
        let device = inner.profiles.device(id)?;
        let (profiles, ident, name) = (inner.profiles.clone(), id.to_string(), info.name.clone());
        let route = inner.profiles.settings(id)?.0;
        let (persona, disk_bytes) = tokio::task::spawn_blocking(move || -> Result<(PersonaSummary, u64)> {
            // Looking must not create persona.json: a profile without one yet (made by an
            // agent, not opened) gets this computer's at its first launch, stood in for here.
            let host = HostFacts::detect();
            let persona = match StoredPersona::read(&profiles.persona_path(&ident))? {
                Some(p) => p,
                None => StoredPersona::V2(Box::new(host_persona(host.os, major.unwrap_or(MIN_KERNEL_MAJOR as u32)))),
            };
            // The exit the last launch used on this route; nothing is looked up here.
            let exit = geo::cached_exit(&profiles.exit_cache_path(&ident), route.as_ref());
            let cfg = persona.fp_config(&host, &name, exit.as_ref(), route.is_some(), major);
            let mut summary = persona_summary(&cfg);
            summary.device = match persona.android_model() {
                Some(model) => format!("{} ({model})", device.label()),
                None => device.label().to_string(),
            };
            summary.device_note = persona.device_note(host.os);
            summary.device_id = device;
            summary.device_origin = persona.device_origin();
            // Keys left out of the fp-config are answered by the kernel from this computer.
            if summary.screen.is_none() {
                summary.screen = host.screen.as_ref().map(|s| format!("{}x{}", s.width, s.height));
            }
            if summary.hardware_concurrency == 0 {
                summary.hardware_concurrency = host.cores;
            }
            if summary.device_memory_gb.is_none() {
                summary.device_memory_gb = host.memory_bytes.map(crate::engine::persona::device_memory_gb);
            }
            summary.geo_place = exit.as_ref().and_then(ExitGeo::place);
            summary.geo_source = match (&route, &exit) {
                (Some(_), _) => GeoSource::Proxy,
                (None, Some(_)) => GeoSource::Network,
                (None, None) => GeoSource::Computer,
            };
            if route.is_some() && exit.is_none() {
                // Looked up when the browser opens.
                summary.timezone = None;
                summary.language = None;
            }
            Ok((summary, dir_size(&profiles.user_data_dir(&ident))))
        })
        .await
        .map_err(|e| CoreError::Other(e.to_string()))??;
        let persona = PersonaSummary { browser_version: status.version, ..persona };

        let running = inner.sessions.lock().unwrap().values().find(|s| s.identity_id == id && s.alive()).cloned();
        let (signed_in_sites, sites_known) = match running {
            Some(s) => match s.conn.call_timeout("Storage.getCookies", json!({}), None, Duration::from_secs(3)).await {
                Ok(r) => {
                    let list = r.get("cookies").and_then(|c| c.as_array()).cloned().unwrap_or_default();
                    (group_sites(&list), true)
                }
                Err(_) => (vec![], false),
            },
            None => (vec![], false),
        };
        Ok(IdentityDetail { info, persona, proxy, start_url, disk_bytes, signed_in_sites, sites_known })
    }

    /// Applied at the next launch. The password goes to the secret store; a proxy without one
    /// (or None) deletes the saved one.
    pub fn set_proxy(&self, id: &str, proxy: Option<ProxyConfig>) -> Result<()> {
        self.inner.profiles.set_proxy(id, proxy, self.inner.cfg.secrets.as_ref())?;
        self.sync_changed(id);
        Ok(())
    }

    /// The saved proxy password, so the shell can keep it when a proxy edit leaves the password
    /// field untouched. Never shown, logged or sent to agents. A store that cannot be read is an
    /// error, so a caller never mistakes it for "no password" (and deletes the saved one).
    pub fn proxy_password(&self, id: &str) -> Result<Option<String>> {
        self.inner.profiles.get(id)?;
        self.inner.cfg.secrets.get(&proxy_secret_key(id))
    }

    /// "Test proxy": asks the configured geo endpoints through `proxy` (checked like
    /// `set_proxy`; `InvalidInput` when it would not be saved). A proxy that does not work is
    /// an `Ok(ProxyTestResult::Failed)`, never an error.
    pub async fn test_proxy(&self, proxy: &ProxyConfig) -> Result<ProxyTestResult> {
        let p = normalize_proxy(proxy)?;
        Ok(crate::engine::geo::test_proxy(&p, &self.inner.cfg.geo_endpoints, crate::engine::geo::DEFAULT_TIMEOUT).await)
    }

    /// http/https only; applied at the next launch.
    pub fn set_start_url(&self, id: &str, url: Option<String>) -> Result<()> {
        self.inner.profiles.set_start_url(id, url)?;
        self.sync_changed(id);
        Ok(())
    }

    /// Deletes the identity's cookies, storage, history and cache; keeps its name, persona and
    /// settings. Refused while the identity is open or opening.
    pub async fn clear_browsing_data(&self, id: &str) -> Result<()> {
        let inner = &self.inner;
        let lock = inner.open_lock(id);
        let _held = lock.try_lock().map_err(|_| CoreError::IdentityInUse(id.to_string()))?;
        if inner.sessions.lock().unwrap().values().any(|s| s.identity_id == id) {
            return Err(CoreError::IdentityInUse(id.to_string()));
        }
        let (profiles, ident) = (inner.profiles.clone(), id.to_string());
        let r = tokio::task::spawn_blocking(move || profiles.clear_user_data(&ident)).await.map_err(|e| CoreError::Other(e.to_string()))?;
        self.sync_changed(id);
        r
    }

    /// Removes what an interrupted `clear_browsing_data` left behind, for one identity or all.
    /// Goes on past failures; each one is logged, none is returned.
    async fn sweep_clear_leftovers(&self, id: Option<String>) {
        let profiles = self.inner.profiles.clone();
        let failures = tokio::task::spawn_blocking(move || -> Vec<String> {
            let ids = match id {
                Some(id) => vec![id],
                None => match profiles.list() {
                    Ok(l) => l.into_iter().map(|i| i.id).collect(),
                    Err(e) => return vec![format!("listing profiles: {e}")],
                },
            };
            ids.iter().filter_map(|i| profiles.sweep_clear_leftovers(i).err().map(|e| format!("{i}: {e}"))).collect()
        })
        .await
        .unwrap_or_default();
        for f in failures {
            self.inner.log(LogLevel::Warn, format!("could not remove leftovers of an interrupted data clear ({f})"));
        }
    }

    pub fn kernel_status(&self) -> KernelStatus {
        let path = match (self.inner.fixed_kernel(), self.inner.managed()) {
            (Some(p), _) => p,
            (None, Some(m)) => m.active().map(|k| m.store().exe_path(&k)).unwrap_or_default(),
            (None, None) => PathBuf::new(),
        };
        kernel_status(&path, KernelCache::load(&self.inner.kernel_cache_file()))
    }

    pub fn sessions(&self) -> Vec<SessionInfo> {
        let list: Vec<Arc<Session>> = self.inner.sessions.lock().unwrap().values().cloned().collect();
        list.iter().map(|s| self.inner.info(s)).collect()
    }

    pub fn handoff_clicked(&self, session_id: &str) {
        self.inner.handoff.clicked(session_id);
    }

    /// Tray "Done": the person finished the active handoff.
    pub fn handoff_done(&self) {
        if let Some(id) = self.inner.handoff.active() {
            self.inner.handoff.complete(&id);
        }
    }

    pub fn active_handoff(&self) -> Option<HandoffNotice> {
        self.inner.handoff.active_notice()
    }

    pub fn queued_handoffs(&self) -> usize {
        self.inner.handoff.queued()
    }

    /// Opens a browser for an identity, by id only (the UI path), hidden like an agent's. An
    /// identity that is already open returns its existing session.
    pub async fn open_identity(&self, id: &str) -> Result<SessionInfo> {
        let ident = self.inner.profiles.get(id)?;
        let s = self.open_session(ident, OpenedBy::Person).await?;
        self.inner.use_downloads(&s, DownloadUser::Person).await;
        Ok(self.inner.info(&s))
    }

    /// Opens (or reuses) the identity's browser for the person: the window is shown and stays
    /// shown (handoffs do not hide it) until `tuck_away`.
    pub async fn open_identity_for_person(&self, id: &str) -> Result<SessionInfo> {
        let ident = self.inner.profiles.get(id)?;
        // Refuse before launching anything, so a refusal leaves no hidden browser behind.
        self.check_window_free(None)?;
        let (s, launched) = self.open_session_flag(ident, OpenedBy::Person).await?;
        if let Err(e) = self.show_window(&s.id).await {
            if launched {
                let _ = self.close_identity(&s.id).await;
            }
            return Err(e);
        }
        self.inner.use_downloads(&s, DownloadUser::Person).await;
        Ok(self.inner.info(&s))
    }

    /// Saves the downloads of browser `session_id` in `dir` from now on (made if missing). The
    /// folder also changes by itself with the browser's latest user (`CoreConfig::download_dir`).
    pub async fn set_download_dir(&self, session_id: &str, dir: &std::path::Path) -> Result<()> {
        let s = self.inner.session(session_id)?;
        match &s.downloads {
            Some(t) => t.set_dir(dir).await,
            None => {
                let t = DownloadTracker::new(Arc::new(CdpSession::browser(s.conn.clone())), Arc::new(|_| None));
                t.set_dir(dir).await
            }
        }
    }

    /// WindowBusy while another session's handoff window is shown.
    fn check_window_free(&self, session_id: Option<&str>) -> Result<()> {
        let inner = &self.inner;
        if let Some(active) = inner.handoff.active().filter(|a| Some(a.as_str()) != session_id) {
            if inner.presence.current(&active).ok() == Some(Presence::Shown) {
                return Err(CoreError::WindowBusy(
                    "another browser is open for a check you need to finish; finish or tuck that one away first".into(),
                ));
            }
        }
        Ok(())
    }

    /// Shows a session's window outside a handoff and keeps it shown until `tuck_away`.
    /// Refused while another session's handoff window is shown (one window at a time).
    pub async fn show_window(&self, session_id: &str) -> Result<()> {
        let inner = &self.inner;
        inner.session(session_id)?;
        self.check_window_free(Some(session_id))?;
        inner.presence.pin(session_id, true)?;
        if let Err(e) = inner.presence.show(session_id).await {
            let _ = inner.presence.pin(session_id, false);
            return Err(e);
        }
        inner.touch_session(session_id);
        Ok(())
    }

    /// Hides a session's window now (also one the person opened), ignoring recent input.
    pub async fn tuck_away(&self, session_id: &str) -> Result<()> {
        let inner = &self.inner;
        inner.session(session_id)?;
        inner.presence.pin(session_id, false)?;
        // Its own active handoff: let a show still in flight from a notice click land first (so
        // the hide below wins), and let a later click show the window again.
        inner.handoff.window_hidden(session_id).await;
        inner.presence.hide_now(session_id).await?;
        inner.handoff.hidden(session_id);
        inner.touch_session(session_id);
        Ok(())
    }

    /// A JPEG of the session's page, at most `max_width` px wide, without activating or raising
    /// the window; at most one capture per 2 s per session (the last image otherwise).
    pub async fn thumbnail(&self, session_id: &str, max_width: u32) -> Result<Vec<u8>> {
        let page = self.inner.session(session_id)?.page.clone();
        page.thumbnail(max_width).await
    }

    /// A live view of the session's page (see `cdp::screencast`): screencast frames at a few
    /// frames a second, captures every 2 s when the screencast goes quiet. It never activates or
    /// shows the window and runs nothing in the page. Dropping the view stops it; it ends by
    /// itself when the browser closes.
    pub fn live_view(&self, session_id: &str, opts: LiveViewOptions) -> Result<LiveView> {
        let s = self.inner.session(session_id)?;
        if !s.alive() {
            return Err(CoreError::UnknownSession(session_id.to_string()));
        }
        let weak = Arc::downgrade(&s.page);
        let width = opts.max_width;
        let capture: CaptureFn = Arc::new(move || {
            let page = weak.upgrade();
            Box::pin(async move {
                let page = page.ok_or_else(|| CoreError::Page("the page is gone".into()))?;
                let jpeg = page.thumbnail(width).await?;
                Ok(base64::engine::general_purpose::STANDARD.encode(jpeg))
            })
        });
        Ok(screencast::start(
            Arc::new(s.page.page_session().clone()),
            s.page.session_id().to_string(),
            s.conn.subscribe(),
            s.page.gone_signal(),
            capture,
            opts,
        ))
    }

    /// The MCP path: an identity by exact name, else by id, else a new one with that name.
    async fn open_by_name(&self, name_or_id: &str, caller: &McpCaller) -> Result<Arc<Session>> {
        let ident = {
            let _r = self.inner.resolve_lock.lock().unwrap();
            self.inner.profiles.resolve_or_create(name_or_id)?
        };
        self.open_for_agent(ident, caller).await
    }

    /// The MCP path for a caller limited to `allowed` identity ids: by id only, refused outside
    /// `allowed`, never creates an identity. The scope is checked on the id that is opened, so
    /// nothing outside it is launched, created or marked as in use.
    async fn open_scoped(&self, identity_id: &str, allowed: &[String], caller: &McpCaller) -> Result<Arc<Session>> {
        if !allowed.iter().any(|a| a == identity_id) {
            return Err(CoreError::OutOfScope(format!("the profile {identity_id} is not in this conversation's scope")));
        }
        let ident = self.inner.profiles.get(identity_id)?;
        self.open_for_agent(ident, caller).await
    }

    async fn open_for_agent(&self, ident: IdentityInfo, caller: &McpCaller) -> Result<Arc<Session>> {
        let s = self.open_session(ident, OpenedBy::Agent { name: caller.client.clone() }).await?;
        // An agent working in a browser the person opened: it stays the person's, marked as in
        // use by this caller until it lets go or its MCP session ends.
        if s.opened_by == OpenedBy::Person {
            let name = caller.client.clone().unwrap_or_else(|| AGENT.into());
            s.in_use_by.lock().unwrap().add(caller.key(), name);
            self.inner.touch_session(&s.id);
        }
        Ok(s)
    }

    async fn open_session(&self, ident: IdentityInfo, by: OpenedBy) -> Result<Arc<Session>> {
        Ok(self.open_session_flag(ident, by).await?.0)
    }

    /// Also says whether a browser was launched (false: an open one was reused).
    async fn open_session_flag(&self, ident: IdentityInfo, by: OpenedBy) -> Result<(Arc<Session>, bool)> {
        let inner = &self.inner;
        let lock = inner.open_lock(&ident.id);
        let _one = lock.lock().await;
        // Deleted while waiting for the lock.
        inner.profiles.get(&ident.id)?;
        let existing = inner.sessions.lock().unwrap().values().find(|s| s.identity_id == ident.id && s.alive()).cloned();
        if let Some(s) = existing {
            return Ok((s, false));
        }
        // The first engine download is running: wait for it like a sign-in, then go on.
        let waited = match inner.managed() {
            Some(mgr) if mgr.first_install_running() => {
                if !mgr.wait_first_install(FIRST_INSTALL_WAIT).await {
                    return Err(CoreError::EngineDownloading(ENGINE_DOWNLOADING.into()));
                }
                true
            }
            _ => false,
        };
        let license = inner.cfg.license.token().await?;
        self.sweep_clear_leftovers(Some(ident.id.clone())).await;
        self.sync_before_open(&ident.id).await;
        // A newer copy may have brought another name.
        let ident = inner.profiles.get(&ident.id)?;
        let r = self.launch_and_attach(&ident, license, waited, by).await;
        if r.is_err() {
            // The engine may have written to the profile before it gave up.
            self.schedule_sync(&ident.id, Duration::ZERO);
        }
        r
    }

    async fn launch_and_attach(&self, ident: &IdentityInfo, license: String, waited: bool, by: OpenedBy) -> Result<(Arc<Session>, bool)> {
        let inner = &self.inner;
        // Fail closed: a configured proxy that is not valid stops the launch.
        let proxy = inner.profiles.launch_proxy_config(&ident.id, inner.cfg.secrets.as_ref())?;
        let proxy_server = proxy.as_ref().map(crate::engine::profiles::inline_server);
        let start_url = match inner.profiles.settings(&ident.id)?.1 {
            Some(u) => Some(crate::engine::profiles::validate_start_url(&u)?),
            None => None,
        };
        // Time zone, languages and WebRTC follow the exit; a proxy without one is not opened.
        let exit = self.exit_for_launch(ident, proxy.as_ref()).await?;
        let via_proxy = exit.as_ref().is_some_and(|e| e.via_proxy);
        let exit = exit.map(|e| e.exit);

        let profiles = inner.profiles.clone();
        let id = ident.id.clone();
        let major = chrome_major(self.kernel_version().as_deref()).unwrap_or(MIN_KERNEL_MAJOR as u32);
        let (persona, host) = tokio::task::spawn_blocking(move || -> Result<(StoredPersona, HostFacts)> {
            Ok((profiles.persona_or_host(&id, major)?, HostFacts::detect()))
        })
        .await
        .map_err(|e| CoreError::Other(e.to_string()))??;
        let fp = FpWrite { persona, host, label: ident.name.clone(), exit, via_proxy };

        let mut spec = LaunchSpec {
            kernel: PathBuf::new(),
            user_data_dir: inner.profiles.user_data_dir(&ident.id),
            fp_config: inner.profiles.fp_config_path(&ident.id),
            license,
            extra_args: inner.cfg.extra_args.clone(),
            proxy_server,
            start_url,
            webauthn_store: Some(inner.profiles.passkeys_path(&ident.id)),
        };
        let (kernel, lease) = self.launch_kernel(&mut spec, waited, &fp).await?;
        let sid = uuid::Uuid::new_v4().to_string();
        match self.attach(&sid, ident, kernel, lease, &spec.kernel, by).await {
            Ok(s) => {
                let _ = inner.profiles.touch(&ident.id);
                Ok((s, true))
            }
            Err((e, kernel)) => {
                inner.presence.unregister(&sid);
                kernel.kill().await;
                Err(e)
            }
        }
    }

    /// The exit a launch presents (cached per profile, see `engine::geo::exit_for_launch`).
    /// With a proxy and no answer the launch is refused: `ProxyUnreachable` when the proxy is to
    /// blame, `GeoLookupFailed` when it works but its location could not be looked up. Without
    /// a proxy and no answer, None: this computer's settings.
    async fn exit_for_launch(&self, ident: &IdentityInfo, proxy: Option<&ProxyConfig>) -> Result<Option<geo::LaunchExit>> {
        let inner = &self.inner;
        let path = inner.profiles.exit_cache_path(&ident.id);
        let now = now_ms();
        let r = geo::exit_for_launch(&path, proxy, &inner.cfg.geo_endpoints, geo::DEFAULT_TIMEOUT, now).await;
        match (r, proxy) {
            (Ok(exit), _) => {
                if exit.is_none() && !inner.cfg.geo_endpoints.is_empty() {
                    inner.log(LogLevel::Info, format!("couldn't look up where {} connects from; using this computer's time zone and language", ident.name));
                }
                if let Some(since) = exit.as_ref().and_then(|e| e.stale_since) {
                    let hours = now.saturating_sub(since) / 3_600_000;
                    inner.log(
                        LogLevel::Warn,
                        format!("couldn't look up the location of the proxy for {}; using the one found {hours} hours ago", ident.name),
                    );
                }
                Ok(exit)
            }
            (Err(f), Some(p)) => Err(launch_refusal(&ident.name, p, &f)),
            // exit_for_launch fails only with a proxy
            (Err(_), None) => Ok(None),
        }
    }

    /// Launches on the fixed kernel, or on the managed one (switching to a downloaded update
    /// when no browser is open). A newly activated managed kernel that fails to start twice in
    /// a row is replaced by the previous one, and this launch is tried once more on that.
    /// `waited`: this open waited for the first engine download; no kernel after it means the
    /// download failed (Burrowser retries it), said as `EngineDownloading`.
    /// The fp-config is written for the kernel each attempt uses (its Chrome major goes into the
    /// user agent; an Android persona needs the mobile patches).
    async fn launch_kernel(&self, spec: &mut LaunchSpec, waited: bool, fp: &FpWrite) -> Result<(KernelProcess, Option<KernelLease>)> {
        let inner = &self.inner;
        let Some(mgr) = inner.managed() else {
            spec.kernel = inner.fixed_kernel().unwrap_or_default();
            fp.write(&spec.fp_config, self.kernel_status().version.as_deref())?;
            return Ok((launcher::launch(spec).await?, None));
        };
        let mut retried = false;
        loop {
            let lease = mgr.lease().map_err(|e| match e {
                // it failed or is still going: Burrowser tries again on its own
                KernelError::NoKernel if waited || mgr.first_install_running() => CoreError::EngineDownloading(ENGINE_DOWNLOADING.into()),
                e => kernel_error(e),
            })?;
            spec.kernel = lease.exe.clone();
            let id = lease.kernel.id.clone();
            fp.write(&spec.fp_config, Some(&lease.kernel.version))?;
            if lease.promoted {
                inner.log(LogLevel::Info, format!("switched to browser engine {id}"));
                inner.cleanup_kernels();
            }
            match launcher::launch(spec).await {
                Ok(k) => {
                    if let Err(e) = mgr.record_launch(&id, LaunchOutcome::Started) {
                        inner.log(LogLevel::Warn, format!("could not save the browser engine state: {e}"));
                    }
                    return Ok((k, Some(lease)));
                }
                Err(e @ (CoreError::StartupCrash(_) | CoreError::StartupTimeout(_))) => {
                    drop(lease);
                    let fallback = match mgr.record_launch(&id, LaunchOutcome::StartupFailed) {
                        Ok(f) => f,
                        Err(err) => {
                            inner.log(LogLevel::Warn, format!("could not save the browser engine state: {err}"));
                            None
                        }
                    };
                    let Some(f) = fallback else { return Err(e) };
                    inner.log(
                        LogLevel::Warn,
                        format!("browser engine {} failed to start twice; went back to {} ({e})", f.from, f.to),
                    );
                    inner.cleanup_kernels();
                    if retried {
                        return Err(e);
                    }
                    retried = true;
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn attach(
        &self,
        sid: &str,
        ident: &IdentityInfo,
        kernel: KernelProcess,
        kernel_lease: Option<KernelLease>,
        kernel_exe: &std::path::Path,
        by: OpenedBy,
    ) -> std::result::Result<Arc<Session>, (CoreError, KernelProcess)> {
        let inner = &self.inner;
        let setup = async {
            let conn = kernel.conn.clone();
            let target = CdpPage::first_page_target(&conn, Duration::from_secs(5)).await?;
            let page = Arc::new(CdpPage::attach(conn.clone(), &target).await?);
            let window_id = page.window_id().await?;
            Ok::<_, CoreError>((conn, page, window_id))
        };
        let (conn, page, window_id) = match setup.await {
            Ok(v) => v,
            Err(e) => return Err((e, kernel)),
        };

        inner.presence.register(sid, window_id);
        // An open whose caller went away (the MCP request was cancelled) is dropped mid-await;
        // the kernel dies with it (kill_on_drop) and this takes the registration with it.
        let mut registered = Unregister(Some((inner.presence.clone(), sid.to_string())));
        // The controller already says 'hidden'; make the kernel agree.
        let hide = conn
            .call("Browser.fpSetWindowPresence", json!({ "windowId": window_id, "presence": "hidden" }), None)
            .await;
        let supports_presence = match hide {
            Ok(_) => true,
            Err(e) if e.to_string().contains("wasn't found") => {
                inner.log(LogLevel::Warn, "this kernel has no Browser.fpSetWindowPresence; the window cannot be hidden");
                false
            }
            Err(e) => return Err((e, kernel)),
        };
        // Remember what this kernel is for kernel_status().
        let version = conn
            .call("Browser.getVersion", json!({}), None)
            .await
            .ok()
            .and_then(|v| v.get("product").and_then(|p| p.as_str()).and_then(version_from_product));
        let cache = KernelCache {
            path: kernel_exe.display().to_string(),
            version,
            supports_presence: Some(supports_presence),
        };
        let cache_file = inner.kernel_cache_file();
        let _ = tokio::task::spawn_blocking(move || cache.save(&cache_file)).await;

        if let Err(e) = page.install_input_hooks().await {
            return Err((e, kernel));
        }
        let (dirty, dirty_rx) = mpsc::unbounded_channel();
        let downloads = inner
            .cfg
            .download_dir
            .clone()
            .map(|f| Arc::new(DownloadTracker::new(Arc::new(CdpSession::browser(conn.clone())), f)));
        let session = Arc::new(Session {
            id: sid.to_string(),
            identity_id: ident.id.clone(),
            identity_name: ident.name.clone(),
            page: page.clone(),
            conn: conn.clone(),
            kernel,
            kernel_lease: Mutex::new(kernel_lease),
            opened_by: by,
            in_use_by: Mutex::new(UseMarks::default()),
            runs: Mutex::new(Vec::new()),
            downloads: downloads.clone(),
            download_warned: std::sync::atomic::AtomicBool::new(false),
            started_at: now_ms(),
            dirty,
        });
        inner.sessions.lock().unwrap().insert(sid.to_string(), session.clone());
        registered.0 = None;

        // SessionUpdated: url/title (page changes), shown, needs_you; 500 ms after a burst, and
        // only when something visible changed.
        let weak = Arc::downgrade(&self.inner);
        let id = sid.to_string();
        let mut last: Option<SessionInfo> = None;
        debounce::spawn(Duration::from_millis(500), dirty_rx, move || {
            let Some(c) = weak.upgrade() else { return };
            let Ok(s) = c.session(&id) else { return };
            let info = c.info(&s);
            if last.as_ref() != Some(&info) {
                last = Some(info.clone());
                c.emit(CoreEvent::SessionUpdated(info));
            }
        });
        let mut changes = page.changes();
        let dirty = session.dirty.clone();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                if dirty.send(()).is_err() {
                    break;
                }
            }
        });

        // A browser that exits by itself, or a page that is closed or crashes, ends the session.
        // Real input from the person is read from the page when a hide is attempted (CoreInput).
        let mut exited = session.kernel.exit_signal();
        let mut gone = page.gone_signal();
        let weak = Arc::downgrade(&self.inner);
        let id = sid.to_string();
        tokio::spawn(async move {
            let page_crash = tokio::select! {
                _ = exited.wait_for(|e| *e) => None,
                g = gone.wait_for(|g| g.is_some()) => Some(g.ok().and_then(|g| *g).map(|g| g.crashed).unwrap_or(false)),
            };
            let Some(c) = weak.upgrade() else { return };
            let s = c.session(&id).ok();
            let crashed = match &s {
                Some(s) => {
                    let conn_closed = s.conn.is_closed();
                    if page_crash == Some(false) && conn_closed {
                        // The pipe closed: the kernel is going away. Give it a moment to exit so
                        // its status tells a crash from the person quitting.
                        let mut ex = s.kernel.exit_signal();
                        let _ = tokio::time::timeout(Duration::from_secs(2), ex.wait_for(|e| *e)).await;
                    }
                    crate::types::session_end_crashed(page_crash, conn_closed, s.kernel.exited_cleanly())
                }
                None => false,
            };
            if c.forget(&id, crashed) {
                c.log(LogLevel::Info, format!("browser of session {id} went away{}", if crashed { " (crashed)" } else { "" }));
            }
            // The page is gone but the browser may still run: close it.
            if let Some(s) = s {
                let _ = s.conn.call_timeout("Browser.close", json!({}), None, Duration::from_secs(3)).await;
                s.kernel.wait_or_kill(Duration::from_secs(5)).await;
                s.conn.close();
                c.release_kernel(&s);
                Core { inner: c }.schedule_sync(&s.identity_id, Duration::ZERO);
            }
        });

        if let Some(t) = downloads {
            // watched before the folder is set, so no download event is missed
            let (w1, w2) = (Arc::downgrade(&self.inner), Arc::downgrade(&self.inner));
            let id = sid.to_string();
            let name = ident.name.clone();
            crate::downloads::watch(
                t,
                &conn,
                move |done| {
                    if let Some(c) = w1.upgrade() {
                        c.download_ended(&id, done.user, done.path, done.state);
                    }
                },
                move |n| {
                    if let Some(c) = w2.upgrade() {
                        c.log(LogLevel::Warn, format!("missed {n} events of the browser of {name}; a download may not be reported"));
                    }
                },
            );
            // until someone else uses it, a browser's downloads go to the default project
            inner.use_downloads(&session, DownloadUser::Person).await;
        }

        inner.emit(CoreEvent::SessionOpened { session: inner.info(&session) });
        Ok(session)
    }

    /// Closes the browser cleanly (Browser.close, then kill after 5 s). The identity is kept.
    pub async fn close_identity(&self, session_id: &str) -> Result<()> {
        let s = self.inner.session(session_id)?;
        self.inner.forget(session_id, false);
        let _ = s.conn.call_timeout("Browser.close", json!({}), None, Duration::from_secs(3)).await;
        s.kernel.wait_or_kill(Duration::from_secs(5)).await;
        s.conn.close();
        self.inner.release_kernel(&s);
        self.schedule_sync(&s.identity_id, Duration::ZERO);
        Ok(())
    }
}

/// Unregisters a session from presence when dropped while still holding it.
struct Unregister(Option<(Arc<PresenceController>, String)>);

impl Drop for Unregister {
    fn drop(&mut self) {
        if let Some((presence, sid)) = self.0.take() {
            presence.unregister(&sid);
        }
    }
}

/// MCP view of the core's sessions.
struct CoreSessions(Weak<Inner>);

struct McpSessionHandle {
    core: Core,
    session: Arc<Session>,
}

#[async_trait]
impl McpSession for McpSessionHandle {
    fn id(&self) -> String {
        self.session.id.clone()
    }
    fn identity(&self) -> String {
        self.session.identity_name.clone()
    }
    fn identity_id(&self) -> String {
        self.session.identity_id.clone()
    }
    fn page(&self) -> Arc<dyn McpPage> {
        self.session.page.clone()
    }
    /// A browser the person opened is only let go of (it stays open); the agent's own is closed.
    async fn close(&self, caller: &McpCaller) -> Result<CloseOutcome> {
        if self.session.opened_by == OpenedBy::Person {
            self.core.inner.release_agent(&self.session.id, &caller.key());
            return Ok(CloseOutcome::Detached);
        }
        self.core.close_identity(&self.session.id).await?;
        Ok(CloseOutcome::Closed)
    }
}

impl CoreSessions {
    fn core(&self) -> Result<Core> {
        self.0.upgrade().map(|inner| Core { inner }).ok_or_else(|| CoreError::Other("Burrowser is shutting down".into()))
    }
}

#[async_trait]
impl McpSessions for CoreSessions {
    fn identities(&self) -> Result<Vec<McpIdentity>> {
        let core = self.core()?;
        Ok(core.inner.profiles.list()?.into_iter().map(|i| McpIdentity { id: i.id, name: i.name }).collect())
    }

    async fn open(&self, identity: &str, caller: &McpCaller) -> Result<Arc<dyn McpSession>> {
        let core = self.core()?;
        let session = core.open_by_name(identity, caller).await?;
        Ok(Arc::new(McpSessionHandle { core, session }))
    }

    async fn open_scoped(&self, identity_id: &str, allowed: &[String], caller: &McpCaller) -> Result<Arc<dyn McpSession>> {
        let core = self.core()?;
        let session = core.open_scoped(identity_id, allowed, caller).await?;
        Ok(Arc::new(McpSessionHandle { core, session }))
    }

    fn get(&self, id: &str) -> Result<Arc<dyn McpSession>> {
        let core = self.core()?;
        let session = core.inner.session(id)?;
        Ok(Arc::new(McpSessionHandle { core, session }))
    }

    fn note_run(&self, session_id: &str, run: &str) {
        let Ok(c) = self.core() else { return };
        let Ok(s) = c.inner.session(session_id) else { return };
        let added = {
            let mut runs = s.runs.lock().unwrap();
            let new = !runs.iter().any(|r| r == run);
            if new {
                runs.push(run.to_string());
                // a browser kept open across many conversations keeps only the recent runs
                if runs.len() > 32 {
                    runs.remove(0);
                }
            }
            new
        };
        if added {
            c.inner.touch_session(session_id);
        }
    }

    fn release(&self, session_id: &str, caller: &McpCaller) {
        if let Some(inner) = self.0.upgrade() {
            inner.release_agent(session_id, &caller.key());
        }
    }

    async fn note_user(&self, session_id: &str, run: Option<&str>, caller: &McpCaller) {
        let Ok(c) = self.core() else { return };
        let Ok(s) = c.inner.session(session_id) else { return };
        let user = match run {
            Some(r) => DownloadUser::Run(r.to_string()),
            None => DownloadUser::Caller(caller.key()),
        };
        c.inner.use_downloads(&s, user).await;
    }

    fn take_downloads(&self, caller: &McpCaller, run: Option<&str>) -> Vec<PathBuf> {
        match self.0.upgrade() {
            Some(inner) => inner.caller_downloads.take(run, &caller.key()),
            None => Vec::new(),
        }
    }
}

/// `in_use_by` for an agent that sent no client name.
const AGENT: &str = "agent";

/// Reads the person's last input from the session's page (isolated-world hook).
struct CoreInput(Weak<Inner>);

#[async_trait]
impl UserInputSource for CoreInput {
    async fn idle_ms(&self, session_id: &str) -> Option<u64> {
        let page = self.0.upgrade()?.session(session_id).ok()?.page.clone();
        page.user_idle_ms().await
    }
}

struct CoreHandoff(HandoffCoordinator, Weak<Inner>);

#[async_trait]
impl McpHandoff for CoreHandoff {
    /// Dropping this future (the agent's request went away) cancels the handoff.
    async fn run(&self, session_id: &str, reason: HandoffReason) -> Result<HandoffResult> {
        let h = self.0.run(session_id, reason);
        let cancel = h.cancel_on_drop();
        // Queued: needs_you is now true.
        if let Some(c) = self.1.upgrade() {
            c.touch_session(session_id);
        }
        let r = h.await;
        cancel.disarm();
        if let Some(c) = self.1.upgrade() {
            c.touch_session(session_id);
        }
        r
    }
}


/// Which callers (MCP sessions, or stateless clients by name) use a browser the person opened.
/// Each caller has one mark; `SessionInfo.in_use_by` shows the latest.
#[derive(Default)]
struct UseMarks(Vec<(String, String)>);

impl UseMarks {
    fn add(&mut self, key: String, name: String) {
        self.0.retain(|(k, _)| *k != key);
        self.0.push((key, name));
    }

    /// Drops this caller's mark only. True if there was one.
    fn remove(&mut self, key: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|(k, _)| k != key);
        self.0.len() != before
    }

    fn current(&self) -> Option<String> {
        self.0.last().map(|(_, n)| n.clone())
    }
}

/// The Chrome major of a kernel version ("158.0.7600.12" -> 158).
fn chrome_major(version: Option<&str>) -> Option<u32> {
    let v = normalize_kernel_version(version?);
    v.parse::<u32>().ok().filter(|m| *m > 0)
}

/// What a launch writes as fp-config.json, once the kernel is known.
struct FpWrite {
    persona: StoredPersona,
    host: HostFacts,
    label: String,
    exit: Option<ExitGeo>,
    via_proxy: bool,
}

impl FpWrite {
    fn write(&self, path: &std::path::Path, kernel_version: Option<&str>) -> Result<()> {
        if self.persona.is_android() && !kernel_supports_android(kernel_version) {
            return Err(CoreError::DeviceUnavailable(format!(
                "{} is an Android phone profile, and this browser engine can't present one. Update the engine in Settings, then try again.",
                self.label
            )));
        }
        let cfg = self.persona.fp_config(&self.host, &self.label, self.exit.as_ref(), self.via_proxy, chrome_major(kernel_version));
        std::fs::write(path, serde_json::to_vec_pretty(&cfg)?)?;
        Ok(())
    }
}

/// Why a profile with a proxy was not opened, for the person or the agent (never the password:
/// `detail` is already without it).
fn launch_refusal(name: &str, p: &ProxyConfig, f: &geo::LookupFailure) -> CoreError {
    let unreachable = |why: String| CoreError::ProxyUnreachable(format!("Couldn't reach the proxy for {name}{why}"));
    match f.reason {
        ProxyFailure::CannotConnect => unreachable(format!(
            " at {}:{}, so its browser wasn't opened. Check that the proxy is running, or change it in the profile's proxy settings.",
            p.host, p.port
        )),
        ProxyFailure::AuthFailed if p.username.is_none() => unreachable(
            ": it asks for a user name and password, so its browser wasn't opened. Enter them in the profile's proxy settings.".into(),
        ),
        ProxyFailure::AuthFailed => unreachable(
            ": it didn't accept the user name or password, so its browser wasn't opened. Check them in the profile's proxy settings.".into(),
        ),
        ProxyFailure::Timeout => {
            unreachable(": it didn't answer in time, so its browser wasn't opened. Check that it is running, then try again.".into())
        }
        ProxyFailure::LookupFailed => CoreError::GeoLookupFailed(format!(
            "Burrowser couldn't look up the location of the proxy for {name} ({}), so its browser wasn't opened: its time zone and language would not match the proxy. Try again in a moment.",
            f.detail.as_deref().unwrap_or("no answer")
        )),
    }
}

/// What an open says while the first engine download runs (code `engine_downloading`).
pub const ENGINE_DOWNLOADING: &str = "Burrowser is still downloading its browser engine. Try again in a minute.";

/// A managed kernel that cannot be used: no kernel at all is `KernelNotFound`, like a missing
/// fixed kernel.
fn kernel_error(e: KernelError) -> CoreError {
    match e {
        KernelError::NoKernel => CoreError::KernelNotFound(e.to_string()),
        other => CoreError::Other(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::UseMarks;

    #[test]
    fn each_caller_clears_only_its_own_mark() {
        let mut m = UseMarks::default();
        m.add("session:A".into(), "claude-code".into());
        m.add("session:B".into(), "claude-code".into());
        m.add("session:C".into(), "codex".into());
        assert_eq!(m.current().as_deref(), Some("codex"));
        // B's MCP session ends: A and C still use it.
        assert!(m.remove("session:B"));
        assert!(!m.remove("session:B"));
        assert_eq!(m.current().as_deref(), Some("codex"));
        // C detaches: A (same client name as B) still holds its mark.
        assert!(m.remove("session:C"));
        assert_eq!(m.current().as_deref(), Some("claude-code"));
        // A opens again: still one mark for A.
        m.add("session:A".into(), "claude-code".into());
        assert!(m.remove("session:A"));
        assert_eq!(m.current(), None);
    }
}

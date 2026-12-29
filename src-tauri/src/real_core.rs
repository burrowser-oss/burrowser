//! Adapter from the real `burrowser_core::Core` to the shell's [`CoreApi`]. This is the default
//! core; [`crate::fake_core::FakeCore`] runs only with `BURROWSER_CORE=fake`.
//!
//! The mapping functions are plain so they can be tested without a kernel.

use crate::core_api as api;
use crate::kernel::KernelSource;
use async_trait::async_trait;
use burrowser_core as bc;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::broadcast;

pub struct RealCore {
    core: bc::Core,
    events: broadcast::Sender<api::CoreEvent>,
    kernel_source: KernelSource,
}

pub struct StartOptions {
    pub mcp_token: String,
    pub mcp_port: u16,
    /// A fixed engine (env or development build); None for managed engines.
    pub kernel_path: Option<PathBuf>,
    pub kernels: Option<Arc<bc::engine::kernel_manager::KernelManager>>,
    pub kernel_source: KernelSource,
    pub license: Arc<dyn api::LicenseProvider>,
    pub notifier: Arc<dyn api::Notifier>,
    pub secrets: Arc<dyn api::SecretStore>,
    /// The signed-in account (server and API key) for the device library; None: built-in
    /// devices only.
    pub device_account: Option<bc::engine::devices::AccountProvider>,
    /// Answers the `permission_prompt` calls of runs.
    pub approvals: Arc<dyn bc::McpApprovals>,
    /// Where browsers save downloads, by the run key of their latest user.
    pub download_dir: Option<bc::downloads::DownloadDirFn>,
}

/// The shell owns licensing (EngineTokenCache); the core only asks through this bridge.
struct LicenseBridge(Arc<dyn api::LicenseProvider>);

#[async_trait]
impl bc::LicenseProvider for LicenseBridge {
    async fn token(&self) -> bc::Result<String> {
        self.0.token().await.map_err(license_error)
    }
}

/// The person did not sign in when asked: the agent gets the shell's message as is.
pub fn license_error(e: api::CoreError) -> bc::CoreError {
    if e.code == crate::shell::SIGN_IN_REQUIRED {
        bc::CoreError::SignInRequired(e.message)
    } else {
        bc::CoreError::NoLicense(e.message)
    }
}

struct RealLiveView(bc::LiveView);

#[async_trait]
impl api::LiveFrames for RealLiveView {
    async fn next(&mut self) -> Option<api::LiveFrame> {
        let f = self.0.next().await?;
        Some(api::LiveFrame { jpeg_base64: f.jpeg_base64, source: live_source(f.source) })
    }
}

pub fn live_source(s: bc::LiveFrameSource) -> api::LiveSource {
    match s {
        bc::LiveFrameSource::Screencast => api::LiveSource::Screencast,
        bc::LiveFrameSource::Capture => api::LiveSource::Capture,
    }
}

struct NotifierBridge(Arc<dyn api::Notifier>);

/// The core keeps proxy passwords through the shell's keychain.
struct SecretBridge(Arc<dyn api::SecretStore>);

impl bc::SecretStore for SecretBridge {
    fn get(&self, key: &str) -> bc::Result<Option<String>> {
        self.0.get(key).map_err(|e| bc::CoreError::Other(e.message))
    }
    fn set(&self, key: &str, value: &str) -> bc::Result<()> {
        self.0.set(key, value).map_err(|e| bc::CoreError::Other(e.message))
    }
    fn delete(&self, key: &str) -> bc::Result<()> {
        self.0.delete(key).map_err(|e| bc::CoreError::Other(e.message))
    }
}

impl bc::Notifier for NotifierBridge {
    fn notify(&self, n: bc::HandoffNotice) {
        self.0.notify(notice(n));
    }
}

/// Where the engine keeps browser profiles: ~/.burrowser/profiles, or BURROWSER_PROFILES_DIR in
/// development (keeps test identities away from ~/.burrowser).
pub fn profiles_dir() -> PathBuf {
    std::env::var_os("BURROWSER_PROFILES_DIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(bc::default_profiles_dir)
}

impl RealCore {
    /// Starts the core (MCP server on 127.0.0.1 with the shell's token) and forwards its events.
    pub async fn start(o: StartOptions) -> Result<Self, api::CoreError> {
        let mut cfg = bc::CoreConfig::new(o.mcp_token, Arc::new(LicenseBridge(o.license)));
        cfg.mcp_port = o.mcp_port;
        cfg.kernel_path = o.kernel_path;
        cfg.kernels = o.kernels;
        cfg.profiles_dir = profiles_dir();
        cfg.secrets = Arc::new(SecretBridge(o.secrets));
        cfg.approvals = o.approvals;
        cfg.download_dir = o.download_dir;
        if let Some(account) = o.device_account {
            cfg.sync = Some(Arc::new(bc::engine::cloud::CloudClient::new(account.clone())));
            let library = bc::engine::devices::DeviceLibrary::new(account);
            cfg.devices = Arc::new(bc::engine::devices::DeviceSources { library: Some(Arc::new(library)), ..Default::default() });
        }
        let core = bc::Core::start(cfg, Arc::new(NotifierBridge(o.notifier))).await.map_err(error)?;
        let (tx, _) = broadcast::channel(256);
        let mut rx = core.subscribe();
        let fwd = tx.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) => {
                        let _ = fwd.send(event(e));
                    }
                    // missed core events: tell the shell to re-read the state
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = fwd.send(api::CoreEvent::Resync);
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Ok(Self { core, events: tx, kernel_source: o.kernel_source })
    }
}

pub fn kind(k: bc::HandoffKind) -> api::HandoffKind {
    match k {
        bc::HandoffKind::Captcha => api::HandoffKind::Captcha,
        bc::HandoffKind::Payment => api::HandoffKind::Payment,
        bc::HandoffKind::Login => api::HandoffKind::Login,
        bc::HandoffKind::Manual => api::HandoffKind::Manual,
        bc::HandoffKind::Posting => api::HandoffKind::Posting,
    }
}

pub fn notice(n: bc::HandoffNotice) -> api::HandoffNotice {
    api::HandoffNotice { session_id: n.session_id, identity: n.identity, identity_name: n.identity_name, kind: kind(n.kind), host: n.host, note: n.note }
}

pub fn opened_by(o: bc::OpenedBy) -> api::OpenedBy {
    match o {
        bc::OpenedBy::Person => api::OpenedBy::Person,
        bc::OpenedBy::Agent { name } => api::OpenedBy::Agent { name },
    }
}

pub fn session(s: bc::SessionInfo) -> api::SessionInfo {
    api::SessionInfo {
        id: s.id,
        identity: s.identity,
        identity_name: s.identity_name,
        shown: s.shown,
        url: s.url,
        title: s.title,
        opened_by: opened_by(s.opened_by),
        in_use_by: s.in_use_by,
        needs_you: s.needs_you,
        started_at: s.started_at,
        runs: s.runs,
    }
}

pub fn scheme(s: bc::ProxyScheme) -> api::ProxyScheme {
    match s {
        bc::ProxyScheme::Http => api::ProxyScheme::Http,
        bc::ProxyScheme::Https => api::ProxyScheme::Https,
        bc::ProxyScheme::Socks5 => api::ProxyScheme::Socks5,
    }
}

pub fn proxy_to_core(p: api::ProxyConfig) -> bc::ProxyConfig {
    let scheme = match p.scheme {
        api::ProxyScheme::Http => bc::ProxyScheme::Http,
        api::ProxyScheme::Https => bc::ProxyScheme::Https,
        api::ProxyScheme::Socks5 => bc::ProxyScheme::Socks5,
    };
    bc::ProxyConfig { scheme, host: p.host, port: p.port, username: p.username, password: p.password }
}

pub fn profile_init(i: api::ProfileInit) -> bc::ProfileInit {
    let device = match i.device {
        api::Device::Host => bc::Device::Host,
        api::Device::Windows => bc::Device::Windows,
        api::Device::Mac => bc::Device::Mac,
        api::Device::Android => bc::Device::Android,
    };
    bc::ProfileInit { name: i.name, device, proxy: i.proxy.map(proxy_to_core), start_url: i.start_url, groups: i.groups }
}

pub fn device(d: bc::Device) -> api::Device {
    match d {
        bc::Device::Host => api::Device::Host,
        bc::Device::Windows => api::Device::Windows,
        bc::Device::Mac => api::Device::Mac,
        bc::Device::Android => api::Device::Android,
    }
}

pub fn proxy_view(p: bc::ProxySummary) -> api::ProxyView {
    api::ProxyView {
        scheme: scheme(p.scheme),
        host: p.host,
        port: p.port,
        username: p.username,
        has_password: p.has_password,
        password_unreadable: p.password_unreadable,
    }
}

pub fn proxy_test(r: bc::ProxyTestResult) -> api::ProxyTestResult {
    match r {
        bc::ProxyTestResult::Ok { exit: e, latency_ms } => api::ProxyTestResult::Ok {
            exit: api::ExitGeo {
                ip: e.ip,
                country: e.country,
                country_code: e.country_code,
                city: e.city,
                timezone: e.timezone,
                languages: e.languages,
            },
            latency_ms,
        },
        bc::ProxyTestResult::Failed { reason, message } => api::ProxyTestResult::Failed {
            reason: match reason {
                bc::ProxyFailure::CannotConnect => api::ProxyFailure::CannotConnect,
                bc::ProxyFailure::AuthFailed => api::ProxyFailure::AuthFailed,
                bc::ProxyFailure::Timeout => api::ProxyFailure::Timeout,
                bc::ProxyFailure::LookupFailed => api::ProxyFailure::LookupFailed,
            },
            message,
        },
    }
}

pub fn detail(d: bc::IdentityDetail) -> api::IdentityDetail {
    let p = d.persona;
    api::IdentityDetail {
        info: identity(d.info),
        persona: api::PersonaSummary {
            os: p.os,
            browser_version: p.browser_version,
            screen: p.screen,
            language: p.language,
            timezone: p.timezone,
            hardware_concurrency: p.hardware_concurrency,
            device_memory_gb: p.device_memory_gb,
            geo_source: match p.geo_source {
                bc::GeoSource::Proxy => api::GeoSource::Proxy,
                bc::GeoSource::Network => api::GeoSource::Network,
                bc::GeoSource::Computer => api::GeoSource::Computer,
            },
            geo_place: p.geo_place,
            device: p.device,
            gpu: p.gpu,
            ua_major: p.ua_major,
            device_note: p.device_note,
            device_id: device(p.device_id),
            device_origin: p.device_origin.map(|o| match o {
                bc::DeviceOrigin::Library => api::DeviceOrigin::Library,
                bc::DeviceOrigin::BuiltIn => api::DeviceOrigin::Builtin,
                bc::DeviceOrigin::Generated => api::DeviceOrigin::Generated,
            }),
        },
        proxy: d.proxy.map(proxy_view),
        start_url: d.start_url,
        disk_bytes: d.disk_bytes,
        signed_in_sites: d
            .signed_in_sites
            .into_iter()
            .map(|s| api::SiteInfo { site: s.site, cookie_count: s.cookie_count, last_seen: s.last_seen })
            .collect(),
        sites_known: d.sites_known,
    }
}

pub fn kernel(k: bc::KernelStatus, source: KernelSource) -> api::KernelStatus {
    api::KernelStatus {
        found: k.found,
        version: k.version,
        path: Some(k.path).filter(|p| !p.is_empty()),
        supports_presence: k.supports_presence,
        source: Some(source.as_str().into()),
    }
}

pub fn identity(i: bc::IdentityInfo) -> api::IdentityInfo {
    api::IdentityInfo { id: i.id, name: i.name, created_at: i.created_at, last_used_at: i.last_used_at, groups: i.groups }
}

pub fn result(r: bc::HandoffResult) -> api::HandoffResult {
    match r {
        bc::HandoffResult::Resolved => api::HandoffResult::Resolved,
        bc::HandoffResult::Timeout => api::HandoffResult::Timeout,
        bc::HandoffResult::Closed => api::HandoffResult::Closed,
        bc::HandoffResult::Cancelled => api::HandoffResult::Cancelled,
    }
}

pub fn event(e: bc::CoreEvent) -> api::CoreEvent {
    match e {
        bc::CoreEvent::SessionOpened { session: s } => api::CoreEvent::SessionOpened { session: session(s) },
        bc::CoreEvent::SessionUpdated(s) => api::CoreEvent::SessionUpdated { session: session(s) },
        bc::CoreEvent::SessionClosed { session_id, identity, identity_name, crashed } => {
            api::CoreEvent::SessionClosed { session_id, identity, identity_name, crashed }
        }
        bc::CoreEvent::PresenceChanged { session_id, identity, identity_name, shown } => {
            api::CoreEvent::PresenceChanged { session_id, identity, identity_name, shown }
        }
        bc::CoreEvent::HandoffStarted { notice: n } => api::CoreEvent::HandoffStarted { notice: notice(n) },
        bc::CoreEvent::HandoffEnded { session_id, result: r, error } => {
            api::CoreEvent::HandoffEnded { session_id, result: r.map(result), error }
        }
        bc::CoreEvent::SyncChanged { identity } => api::CoreEvent::SyncChanged { identity },
        bc::CoreEvent::Log { level, message } => api::CoreEvent::Log {
            level: match level {
                bc::LogLevel::Info => api::LogLevel::Info,
                bc::LogLevel::Warn => api::LogLevel::Warn,
                bc::LogLevel::Error => api::LogLevel::Error,
            },
            message,
        },
        bc::CoreEvent::Download { session_id, run, path, state } => api::CoreEvent::Download {
            session_id,
            run,
            path: path.to_string_lossy().into_owned(),
            state: match state {
                bc::DownloadState::Completed => api::DownloadState::Completed,
                bc::DownloadState::Canceled => api::DownloadState::Canceled,
            },
        },
    }
}

/// Core errors get a stable code the UI can branch on. The ones the core words itself (a
/// detail after a fixed English prefix) are worded in the current language with that detail;
/// free-text ones keep their message.
pub fn error(e: bc::CoreError) -> api::CoreError {
    error_in(crate::i18n::lang(), e)
}

pub fn error_in(lang: &str, e: bc::CoreError) -> api::CoreError {
    use bc::CoreError as E;
    let t = |key: &str, detail: &str| crate::i18n::tr_in(lang, key, &[("detail", detail)]);
    let worded = match &e {
        E::UnknownSession(_) => Some(t("err.core.unknownSession", "")),
        E::UnknownIdentity(_) => Some(t("err.core.unknownIdentity", "")),
        E::IdentityInUse(_) => Some(t("err.core.identityInUse", "")),
        E::CorruptPersona(d) => Some(t("err.core.corruptPersona", d)),
        E::InvalidName(d) => Some(t("err.core.invalidName", d)),
        E::KernelNotFound(d) => Some(t("err.core.kernelNotFound", d)),
        E::LicenseRejected(d) => Some(t("err.core.licenseRejected", d)),
        E::ConcurrencyLimit(d) => Some(t("err.core.concurrencyLimit", d)),
        E::StartupTimeout(d) => Some(t("err.core.startupTimeout", d)),
        E::StartupCrash(d) => Some(t("err.core.startupCrash", d)),
        E::NoLicense(d) => Some(t("err.core.noLicense", d)),
        // the core's own text (burrowser_core::ENGINE_DOWNLOADING) is what the agent gets
        E::EngineDownloading(_) => Some(t("err.core.engineDownloading", "")),
        E::ProxyUnreachable(m) | E::GeoLookupFailed(m) => launch_refusal_in(lang, m),
        E::InvalidInput(m) => import_refusal_in(lang, m),
        E::Sync(p) => return sync_problem_in(lang, p),
        _ => None,
    };
    let code = match &e {
        E::UnknownSession(_) => "unknown_session",
        E::UnknownIdentity(_) => "unknown_identity",
        E::IdentityInUse(_) => "identity_in_use",
        E::CorruptPersona(_) => "corrupt_persona",
        E::InvalidName(_) => "invalid_name",
        E::KernelNotFound(_) => "kernel_not_found",
        E::EngineDownloading(_) => "engine_downloading",
        E::LicenseRejected(_) => "license_rejected",
        E::ConcurrencyLimit(_) => "concurrency_limit",
        E::StartupTimeout(_) => "startup_timeout",
        E::StartupCrash(_) => "startup_crash",
        E::NoLicense(_) => "no_license",
        E::SignInRequired(_) => "sign_in_required",
        E::Cdp(_) => "cdp",
        E::Timeout(_) => "timeout",
        E::Page(_) => "page",
        E::Handoff(_) => "handoff",
        E::Io(_) => "io",
        E::Json(_) => "json",
        E::ProxyUnreachable(_) => "proxy_unreachable",
        E::GeoLookupFailed(_) => "geo_lookup_failed",
        E::DeviceUnavailable(_) => "device_unavailable",
        E::Http(_) => "http",
        E::InvalidInput(_) => "invalid_input",
        E::Unsupported(_) => "unsupported",
        E::WindowBusy(_) => "window_busy",
        E::OutOfScope(_) => "out_of_scope",
        E::Sync(_) | E::Other(_) => "core",
    };
    api::CoreError::with_code(code, worded.unwrap_or_else(|| e.to_string()))
}

fn sync_problem_in(lang: &str, p: &bc::SyncProblem) -> api::CoreError {
    use bc::SyncProblem as P;
    let mb = |bytes: u64| format!("{} MB", bytes.div_ceil(1_000_000));
    let t = |code, key: &str, vars: &[(&str, &str)]| api::CoreError::with_code(code, crate::i18n::tr_in(lang, key, vars));
    match p {
        P::Offline => t("sync_offline", "err.sync.offline", &[]),
        P::SignedOut => t("sync_signed_out", "err.sync.signedOut", &[]),
        P::OtherAccount => t("sync_other_account", "err.sync.otherAccount", &[]),
        P::PlanRequired => t("sync_plan_required", "err.sync.planRequired", &[]),
        P::LimitReached => t("sync_limit_reached", "err.sync.limitReached", &[]),
        P::TooLarge { size, max } => t("sync_too_large", "err.sync.tooLarge", &[("size", &mb(*size)), ("max", &mb(*max))]),
        P::Other { message } => api::CoreError::with_code("sync", message.clone()),
    }
}

fn sync_view_in(lang: &str, s: bc::SyncStatus) -> api::SyncStatus {
    api::SyncStatus { state: s.state, synced_at: s.synced_at, problem: s.problem.map(|p| sync_problem_in(lang, &p)) }
}

/// The core words a refused profile file (`burrowser_core::engine::import`) in English; the
/// person gets the same sentence in their language. Any other invalid input (None) is shown as is.
fn import_refusal_in(lang: &str, message: &str) -> Option<String> {
    // i18n-ignore: these match the core's text
    const SIMPLE: [(&str, &str); 11] = [
        ("this is not a profile file", "err.import.notProfile"),
        ("this is not a profile file: manifest.json is not valid JSON", "err.import.notProfile"),
        ("this profile file is damaged", "err.import.damaged"),
        ("this profile file is damaged (unsafe path inside)", "err.import.unsafePath"),
        ("this profile file is too large to import", "err.import.tooLarge"),
        ("this profile file has no fingerprint", "err.import.noFingerprint"),
        ("this profile file has an unexpected layout", "err.import.unexpectedLayout"),
        ("this profile's proxy is not a valid address; the profile was not imported", "err.import.proxy.invalid"),
        ("this profile's proxy has no host; the profile was not imported", "err.import.proxy.noHost"),
        ("this profile's proxy has no port; the profile was not imported", "err.import.proxy.noPort"),
        ("this profile's proxy credentials are not valid; the profile was not imported", "err.import.proxy.credentials"),
    ];
    let tr = |key: &str, detail: &str| crate::i18n::tr_in(lang, key, &[("detail", detail)]);
    if let Some((_, key)) = SIMPLE.iter().find(|(text, _)| *text == message) {
        return Some(tr(key, ""));
    }
    if let Some(d) = message.strip_prefix("unsupported profile file format: ") {
        return Some(tr("err.import.unsupportedFormat", d));
    }
    if let Some(v) = message
        .strip_prefix("this profile file was made by a newer app (format v")
        .and_then(|r| r.strip_suffix("); update Burrowser to import it"))
    {
        return Some(tr("err.import.newerApp", v));
    }
    let scheme = message
        .strip_prefix("this profile's proxy (")
        .and_then(|r| r.strip_suffix(") is not supported; the profile was not imported"))?;
    Some(tr("err.import.proxy.unsupported", scheme))
}

/// The core words a refused launch (`launch_refusal` in burrowser-core) in English for the
/// agent; the person gets the same sentence in their language. Text of another shape is None
/// (shown as is).
fn launch_refusal_in(lang: &str, message: &str) -> Option<String> {
    const REACH: &str = "Couldn't reach the proxy for "; // i18n-ignore: matches the core's text
    const CANNOT_CONNECT: &str =
        ", so its browser wasn't opened. Check that the proxy is running, or change it in the profile's proxy settings.";
    const SIMPLE: [(&str, &str); 3] = [
        (
            ": it asks for a user name and password, so its browser wasn't opened. Enter them in the profile's proxy settings.",
            "err.core.proxy.authNeeded",
        ),
        (
            ": it didn't accept the user name or password, so its browser wasn't opened. Check them in the profile's proxy settings.",
            "err.core.proxy.authRejected",
        ),
        (": it didn't answer in time, so its browser wasn't opened. Check that it is running, then try again.", "err.core.proxy.timeout"),
    ];
    const LOOKUP: &str = "Burrowser couldn't look up the location of the proxy for "; // i18n-ignore: matches the core's text
    const LOOKUP_END: &str =
        "), so its browser wasn't opened: its time zone and language would not match the proxy. Try again in a moment.";
    let tr = |key: &str, vars: &[(&str, &str)]| crate::i18n::tr_in(lang, key, vars);
    if let Some(rest) = message.strip_prefix(LOOKUP).and_then(|r| r.strip_suffix(LOOKUP_END)) {
        // the profile name may hold " (", the detail is the last parenthesis
        let (name, detail) = rest.rsplit_once(" (")?;
        return Some(tr("err.core.geoLookupFailed", &[("name", name), ("detail", detail)]));
    }
    let rest = message.strip_prefix(REACH)?;
    if let Some(at) = rest.strip_suffix(CANNOT_CONNECT) {
        let (name, address) = at.rsplit_once(" at ")?;
        let (host, port) = address.rsplit_once(':')?;
        return Some(tr("err.core.proxy.cannotConnect", &[("name", name), ("host", host), ("port", port)]));
    }
    SIMPLE.iter().find_map(|(end, key)| rest.strip_suffix(end).map(|name| tr(key, &[("name", name)])))
}

#[async_trait]
impl api::CoreApi for RealCore {
    fn kind(&self) -> &'static str {
        "engine"
    }
    async fn shutdown(&self) {
        self.core.shutdown().await
    }
    async fn open_identity(&self, name: &str) -> Result<api::SessionInfo, api::CoreError> {
        self.core.open_identity(name).await.map(session).map_err(error)
    }
    async fn close_identity(&self, session_id: &str) -> Result<(), api::CoreError> {
        self.core.close_identity(session_id).await.map_err(error)
    }
    fn sessions(&self) -> Vec<api::SessionInfo> {
        self.core.sessions().into_iter().map(session).collect()
    }
    fn identities(&self) -> Result<Vec<api::IdentityInfo>, api::CoreError> {
        self.core.identities().map(|l| l.into_iter().map(identity).collect()).map_err(error)
    }
    async fn create_identity(&self, init: api::ProfileInit) -> Result<api::IdentityInfo, api::CoreError> {
        self.core.create_identity(profile_init(init)).await.map(identity).map_err(error)
    }
    async fn import_identity(&self, path: &std::path::Path) -> Result<api::IdentityInfo, api::CoreError> {
        self.core.import_identity(path).await.map(identity).map_err(error)
    }
    async fn export_identity(&self, id: &str, path: &std::path::Path) -> Result<(), api::CoreError> {
        self.core.export_identity(id, path).await.map_err(error)
    }
    fn sync_status(&self, id: &str) -> api::SyncStatus {
        sync_view_in(crate::i18n::lang(), self.core.sync_status(id))
    }
    async fn sync_enable(&self, id: &str) -> Result<(), api::CoreError> {
        self.core.sync_enable(id).await.map_err(error)
    }
    async fn sync_disable(&self, id: &str) -> Result<(), api::CoreError> {
        self.core.sync_disable(id).await.map_err(error)
    }
    async fn sync_now(&self, id: &str) -> Result<(), api::CoreError> {
        self.core.sync_now(id).await.map_err(error)
    }
    async fn sync_resolve(&self, id: &str, keep: api::SyncChoice) -> Result<(), api::CoreError> {
        self.core.sync_resolve(id, keep).await.map_err(error)
    }
    async fn cloud_profiles(&self) -> Result<Vec<api::CloudProfile>, api::CoreError> {
        self.core.cloud_profiles().await.map_err(error)
    }
    async fn cloud_add(&self, sync_id: &str) -> Result<api::IdentityInfo, api::CoreError> {
        self.core.sync_add(sync_id).await.map(identity).map_err(error)
    }
    async fn cloud_remove(&self, sync_id: &str) -> Result<(), api::CoreError> {
        self.core.sync_remove(sync_id).await.map_err(error)
    }
    fn device_choices(&self) -> Vec<api::Device> {
        self.core.device_choices().into_iter().map(device).collect()
    }
    async fn new_fingerprint(&self, id: &str) -> Result<(), api::CoreError> {
        self.core.regenerate_persona(id).await.map_err(error)
    }
    fn rename_identity(&self, id: &str, name: &str) -> Result<(), api::CoreError> {
        self.core.rename_identity(id, name).map_err(error)
    }
    fn delete_identity(&self, id: &str) -> Result<(), api::CoreError> {
        self.core.delete_identity(id).map_err(error)
    }
    async fn delete_identity_and_cloud_copy(&self, id: &str) -> Result<(), api::CoreError> {
        self.core.delete_identity_and_cloud_copy(id).await.map_err(error)
    }
    fn set_groups(&self, id: &str, groups: &[String]) -> Result<api::IdentityInfo, api::CoreError> {
        self.core.set_groups(id, groups).map(identity).map_err(error)
    }
    fn register_run_token(&self, token: &str, identity_ids: Vec<String>) {
        self.core.register_run_token(token, identity_ids)
    }
    fn revoke_run_token(&self, token: &str) {
        self.core.revoke_run_token(token)
    }
    fn revoke_all_run_tokens(&self) {
        self.core.revoke_all_run_tokens()
    }
    fn handoff_clicked(&self, session_id: &str) {
        self.core.handoff_clicked(session_id)
    }
    fn handoff_done(&self) {
        self.core.handoff_done()
    }
    fn active_handoff(&self) -> Option<api::HandoffNotice> {
        self.core.active_handoff().map(notice)
    }
    fn queued_handoffs(&self) -> usize {
        self.core.queued_handoffs()
    }
    fn subscribe(&self) -> broadcast::Receiver<api::CoreEvent> {
        self.events.subscribe()
    }
    fn mcp_url(&self) -> String {
        self.core.mcp_url()
    }
    fn mcp_listening(&self) -> bool {
        self.core.mcp_listening()
    }
    async fn open_identity_for_person(&self, id: &str) -> Result<api::SessionInfo, api::CoreError> {
        self.core.open_identity_for_person(id).await.map(session).map_err(error)
    }
    async fn show_window(&self, session_id: &str) -> Result<(), api::CoreError> {
        self.core.show_window(session_id).await.map_err(error)
    }
    async fn tuck_away(&self, session_id: &str) -> Result<(), api::CoreError> {
        self.core.tuck_away(session_id).await.map_err(error)
    }
    async fn thumbnail(&self, session_id: &str, max_width: u32) -> Result<Vec<u8>, api::CoreError> {
        self.core.thumbnail(session_id, max_width).await.map_err(error)
    }
    async fn live_view(&self, session_id: &str, max_width: u32) -> Result<Box<dyn api::LiveFrames>, api::CoreError> {
        let view = self.core.live_view(session_id, bc::LiveViewOptions::with_width(max_width)).map_err(error)?;
        Ok(Box::new(RealLiveView(view)))
    }
    async fn identity_detail(&self, id: &str) -> Result<api::IdentityDetail, api::CoreError> {
        self.core.identity_detail(id).await.map(detail).map_err(error)
    }
    fn proxy_password(&self, id: &str) -> Result<Option<String>, api::CoreError> {
        self.core.proxy_password(id).map_err(error)
    }
    fn set_proxy(&self, id: &str, p: Option<api::ProxyConfig>) -> Result<(), api::CoreError> {
        self.core.set_proxy(id, p.map(proxy_to_core)).map_err(error)
    }
    async fn test_proxy(&self, p: api::ProxyConfig) -> Result<api::ProxyTestResult, api::CoreError> {
        self.core.test_proxy(&proxy_to_core(p)).await.map(proxy_test).map_err(error)
    }
    fn set_start_url(&self, id: &str, url: Option<String>) -> Result<(), api::CoreError> {
        self.core.set_start_url(id, url).map_err(error)
    }
    async fn clear_browsing_data(&self, id: &str) -> Result<(), api::CoreError> {
        self.core.clear_browsing_data(id).await.map_err(error)
    }
    fn kernel_status(&self) -> api::KernelStatus {
        kernel(self.core.kernel_status(), self.kernel_source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::tr_in;

    #[test]
    fn maps_events_errors_and_notices() {
        let n = bc::HandoffNotice { session_id: "s".into(), identity: "work".into(), identity_name: "Work".into(), kind: bc::HandoffKind::Payment, host: "shop.example".into(), note: None };
        assert_eq!(notice(n).kind, api::HandoffKind::Payment);
        assert_eq!(kind(bc::HandoffKind::Posting), api::HandoffKind::Posting);
        let e = event(bc::CoreEvent::SessionClosed { session_id: "s".into(), identity: "work".into(), identity_name: "Work".into(), crashed: true });
        assert_eq!(e, api::CoreEvent::SessionClosed { session_id: "s".into(), identity: "work".into(), identity_name: "Work".into(), crashed: true });
        let e = event(bc::CoreEvent::PresenceChanged { session_id: "s".into(), identity: "work".into(), identity_name: "Work".into(), shown: false });
        assert_eq!(e, api::CoreEvent::PresenceChanged { session_id: "s".into(), identity: "work".into(), identity_name: "Work".into(), shown: false });
        let e = event(bc::CoreEvent::HandoffEnded { session_id: "s".into(), result: None, error: Some("window closed".into()) });
        assert_eq!(e, api::CoreEvent::HandoffEnded { session_id: "s".into(), result: None, error: Some("window closed".into()) });
        let e = event(bc::CoreEvent::Log { level: bc::LogLevel::Warn, message: "m".into() });
        assert_eq!(e, api::CoreEvent::Log { level: api::LogLevel::Warn, message: "m".into() });
        let e = license_error(api::CoreError::with_code(crate::shell::SIGN_IN_REQUIRED, crate::shell::NOT_SIGNED_IN));
        assert_eq!(e.to_string(), "The person is not signed in to Burrowser.");
        let e = error(e);
        assert_eq!(e.code, crate::shell::SIGN_IN_REQUIRED);
        assert!(matches!(license_error(api::CoreError::new("offline")), bc::CoreError::NoLicense(_)));
        // Errors the core words behind a fixed prefix are worded in the person's language.
        let err = error_in("de", bc::CoreError::InvalidInput("this profile file is damaged".into()));
        assert_eq!(err.code, "invalid_input");
        assert_eq!(err.message, "Diese Profildatei ist beschädigt.");
        let err = error_in("fr", bc::CoreError::InvalidInput("this profile file was made by a newer app (format v9); update Burrowser to import it".into()));
        assert!(err.message.contains("v9"), "{}", err.message);
        let err = error_in("en", bc::CoreError::InvalidInput("this profile's proxy (ssh) is not supported; the profile was not imported".into()));
        assert!(err.message.contains("(ssh)"), "{}", err.message);
        let err = error_in("en", bc::CoreError::InvalidInput("unsupported profile file format: other".into()));
        assert_eq!(err.message, "Unsupported profile file format: other");
        let err = error_in("en", bc::CoreError::InvalidInput("something else".into()));
        assert_eq!(err.message, "something else");
        let err = error_in("de", bc::CoreError::IdentityInUse("id-1".into()));
        assert_eq!((err.code, err.message.as_str()), ("identity_in_use", "Der Browser dieses Profils ist offen. Schließ ihn zuerst."));
        let err = error_in("en", bc::CoreError::EngineDownloading(burrowser_core::ENGINE_DOWNLOADING.into()));
        assert_eq!((err.code, err.message.as_str()), ("engine_downloading", burrowser_core::ENGINE_DOWNLOADING));
        let err = error_in("en", bc::CoreError::StartupTimeout("30s".into()));
        assert_eq!(err.message, "The browser did not start in time: 30s");
        let err = error(bc::CoreError::ConcurrencyLimit("1 browser".into()));
        assert_eq!(err.code, "concurrency_limit");
        assert!(err.message.contains("1 browser"));
        // Sync problems keep their kind, so the screen can offer the matching way out.
        let err = error_in("de", bc::CoreError::Sync(bc::SyncProblem::PlanRequired));
        assert_eq!((err.code, err.message), ("sync_plan_required", tr_in("de", "err.sync.planRequired", &[])));
        let err = error_in("en", bc::CoreError::Sync(bc::SyncProblem::TooLarge { size: 123_400_000, max: 100_000_000 }));
        assert_eq!(err.code, "sync_too_large");
        assert!(err.message.contains("124 MB") && err.message.contains("100 MB"), "{}", err.message);
        let v = sync_view_in("en", bc::SyncStatus { state: bc::SyncState::Pending, synced_at: Some(5), problem: Some(bc::SyncProblem::Offline) });
        assert_eq!(
            serde_json::to_value(v).unwrap(),
            serde_json::json!({ "state": "pending", "syncedAt": 5, "problem": { "code": "sync_offline", "message": tr_in("en", "err.sync.offline", &[]) } })
        );
        assert_eq!(event(bc::CoreEvent::SyncChanged { identity: "work".into() }), api::CoreEvent::SyncChanged { identity: "work".into() });
        // A refused launch is worded in the person's language and gets a code the UI can branch on.
        let refused = |m: &str| bc::CoreError::ProxyUnreachable(m.into());
        let err = error_in("de", refused("Couldn't reach the proxy for Work at h:1, so its browser wasn't opened. Check that the proxy is running, or change it in the profile's proxy settings."));
        assert_eq!((err.code, err.message), ("proxy_unreachable", tr_in("de", "err.core.proxy.cannotConnect", &[("name", "Work"), ("host", "h"), ("port", "1")])));
        let err = error_in("en", refused("Couldn't reach the proxy for Work at h:1, so its browser wasn't opened. Check that the proxy is running, or change it in the profile's proxy settings."));
        assert_eq!(err.message, tr_in("en", "err.core.proxy.cannotConnect", &[("name", "Work"), ("host", "h"), ("port", "1")]));
        // English reads exactly as the core's own text
        assert_eq!(err.message, "Couldn't reach the proxy for Work at h:1, so its browser wasn't opened. Check that the proxy is running, or change it in the profile's proxy settings.");
        let err = error_in("fr", refused("Couldn't reach the proxy for Shop: it asks for a user name and password, so its browser wasn't opened. Enter them in the profile's proxy settings."));
        assert_eq!(err.message, tr_in("fr", "err.core.proxy.authNeeded", &[("name", "Shop")]));
        let err = error_in("ja", refused("Couldn't reach the proxy for Shop: it didn't accept the user name or password, so its browser wasn't opened. Check them in the profile's proxy settings."));
        assert_eq!(err.message, tr_in("ja", "err.core.proxy.authRejected", &[("name", "Shop")]));
        let err = error_in("ko", refused("Couldn't reach the proxy for Shop: it didn't answer in time, so its browser wasn't opened. Check that it is running, then try again."));
        assert_eq!(err.message, tr_in("ko", "err.core.proxy.timeout", &[("name", "Shop")]));
        let err = error_in("es", bc::CoreError::GeoLookupFailed("Burrowser couldn't look up the location of the proxy for Work (A) (no answer), so its browser wasn't opened: its time zone and language would not match the proxy. Try again in a moment.".into()));
        assert_eq!((err.code, err.message), ("geo_lookup_failed", tr_in("es", "err.core.geoLookupFailed", &[("name", "Work (A)"), ("detail", "no answer")])));
        // text of another shape is shown as is
        let err = error_in("de", refused("Couldn't reach the proxy for Work at h:1."));
        assert_eq!((err.code, err.message.as_str()), ("proxy_unreachable", "Couldn't reach the proxy for Work at h:1."));
        assert_eq!(error(bc::CoreError::GeoLookupFailed("m".into())).code, "geo_lookup_failed");
        assert_eq!(error(bc::CoreError::DeviceUnavailable("m".into())).code, "device_unavailable");
        let p = api::PersonaSummary { device_id: device(bc::Device::Android), device_origin: Some(api::DeviceOrigin::Builtin), ..crate::fake_core::host_persona() };
        let v = serde_json::to_value(p).unwrap();
        assert_eq!((v["deviceId"].as_str(), v["deviceOrigin"].as_str()), (Some("android"), Some("builtin")));
    }
}

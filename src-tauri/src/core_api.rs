//! The shell's view of `burrowser-core` (see rust-interface.md). The shell codes against
//! [`CoreApi`]; [`crate::fake_core::FakeCore`] stands in by default and
//! `crate::real_core::RealCore` (feature `real-core`) adapts the real `burrowser_core::Core`.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffKind {
    Captcha,
    Payment,
    Login,
    Manual,
    /// The agent tried to post or send something public; the person posts it themselves.
    Posting,
    /// Not from the core: an agent wants to open a browser while nobody is signed in to
    /// Burrowser (see `signin_gate`). It has no session.
    #[serde(rename = "signin")]
    SignIn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffNotice {
    pub session_id: String,
    /// Identity id and name ("" when not known).
    #[serde(default)]
    pub identity: String,
    #[serde(default)]
    pub identity_name: String,
    pub kind: HandoffKind,
    pub host: String,
    pub note: Option<String>,
}

/// Who opened a running browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OpenedBy {
    Person,
    /// `name` is the MCP client name from `initialize` (e.g. "claude-code"), when it sent one.
    Agent { name: Option<String> },
}

/// A running browser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: String,
    /// Identity id.
    pub identity: String,
    pub identity_name: String,
    pub shown: bool,
    pub url: Option<String>,
    pub title: Option<String>,
    pub opened_by: OpenedBy,
    /// The agent using a browser the person opened (MCP client name), if any.
    #[serde(default)]
    pub in_use_by: Option<String>,
    /// A handoff for this session is active or queued.
    pub needs_you: bool,
    pub started_at: i64,
    /// Keys of the conversation runs that opened or used it (`burrowser_core::mcp::run_key`).
    #[serde(default)]
    pub runs: Vec<String>,
}

/// What a site sees of this identity's browser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonaSummary {
    pub os: String,
    /// Kernel version, when known.
    pub browser_version: Option<String>,
    /// "1512x982", when the host screen is known.
    pub screen: Option<String>,
    pub language: Option<String>,
    pub timezone: Option<String>,
    pub hardware_concurrency: u32,
    pub device_memory_gb: Option<f64>,
    /// Where `timezone` and `language` come from.
    pub geo_source: GeoSource,
    /// "Lisbon, Portugal"; None for `Computer`, and for `Proxy` before the first launch (then
    /// `timezone` and `language` are None too).
    pub geo_place: Option<String>,
    /// "Same as this computer", "Windows PC", "Mac", "Android phone (SM-S918U)".
    pub device: String,
    /// The WebGL renderer sites see; None when it is this computer's own.
    pub gpu: Option<String>,
    /// The Chrome major in the user agent; None when the kernel reports its own.
    pub ua_major: Option<u32>,
    /// Set when the profile claims another system than this computer: what still comes from
    /// this computer.
    pub device_note: Option<String>,
    /// The device chosen for the profile.
    pub device_id: Device,
    /// Where its device came from; None for this computer and a Mac.
    pub device_origin: Option<DeviceOrigin>,
}

/// Where a Windows or Android profile's device came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceOrigin {
    /// A real device from Burrowser's device library.
    Library,
    /// A real device from the table built into Burrowser.
    Builtin,
    /// Made up from common hardware: no real device could be had.
    Generated,
}

/// Where a profile's time zone, language and WebRTC address come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GeoSource {
    /// The proxy's location.
    Proxy,
    /// This computer's own internet connection (no proxy).
    Network,
    /// This computer's settings.
    Computer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyScheme {
    Http,
    Https,
    Socks5,
}

/// `Debug` never prints the password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyConfig {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyConfig")
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &burrowser_core::redacted(self.password.as_deref()))
            .finish()
    }
}

/// The device a profile presents to sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    /// Same as this computer.
    #[default]
    Host,
    Windows,
    /// Offered only on a Mac.
    Mac,
    /// Offered only when the browser engine can present one.
    Android,
}

/// A new profile with its settings, created in one step (nothing is created when any setting
/// is refused).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInit {
    pub name: String,
    #[serde(default)]
    pub device: Device,
    #[serde(default)]
    pub proxy: Option<ProxyConfig>,
    #[serde(default)]
    pub start_url: Option<String>,
    #[serde(default)]
    pub groups: Vec<String>,
}

impl From<&str> for ProfileInit {
    /// Default settings: this computer's device, no proxy, no start page, no groups.
    fn from(name: &str) -> Self {
        ProfileInit { name: name.to_string(), device: Device::Host, proxy: None, start_url: None, groups: vec![] }
    }
}

/// A saved proxy without its password: only whether one is saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyView {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub has_password: bool,
    /// The keychain could not be read: whether a password is saved is unknown.
    #[serde(default)]
    pub password_unreadable: bool,
}

/// Where a proxy's traffic comes out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExitGeo {
    pub ip: String,
    pub country: String,
    pub country_code: String,
    pub city: String,
    pub timezone: String,
    #[serde(default)]
    pub languages: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyFailure {
    CannotConnect,
    AuthFailed,
    Timeout,
    LookupFailed,
}

/// "Test proxy": the exit and the round trip, or why it failed (plain text, never the password).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ProxyTestResult {
    #[serde(rename_all = "camelCase")]
    Ok { exit: ExitGeo, latency_ms: u64 },
    #[serde(rename_all = "camelCase")]
    Failed { reason: ProxyFailure, message: String },
}

/// One signed-in site (cookies grouped by eTLD+1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteInfo {
    pub site: String,
    pub cookie_count: u32,
    pub last_seen: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityDetail {
    pub info: IdentityInfo,
    pub persona: PersonaSummary,
    pub proxy: Option<ProxyView>,
    pub start_url: Option<String>,
    pub disk_bytes: u64,
    /// Known only while the browser runs (read from its cookies).
    pub signed_in_sites: Vec<SiteInfo>,
    pub sites_known: bool,
}

/// The fingerprint browser engine on this computer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelStatus {
    pub found: bool,
    pub version: Option<String>,
    pub path: Option<String>,
    /// Whether the engine can hide and show its windows; None until it has run once.
    pub supports_presence: Option<bool>,
    /// Where the path came from: "env" (BURROWSER_KERNEL), "dev" (local build) or "managed"
    /// (downloaded and updated by Burrowser).
    #[serde(default)]
    pub source: Option<String>,
}

/// Where the core keeps secrets such as proxy passwords. The shell implements it with the
/// system keychain; nothing secret goes into identity files.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, CoreError>;
    fn set(&self, key: &str, value: &str) -> Result<(), CoreError>;
    /// Deleting a missing key is not an error.
    fn delete(&self, key: &str) -> Result<(), CoreError>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityInfo {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    /// Groups the person put it in; missing in data written before groups existed.
    #[serde(default)]
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffResult {
    Resolved,
    Timeout,
    Closed,
    /// The agent stopped waiting (request cancelled or its client went away).
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CoreEvent {
    SessionOpened { session: SessionInfo },
    /// url, title, shown or needs_you changed (debounced).
    SessionUpdated { session: SessionInfo },
    /// `identity` is the identity id.
    SessionClosed { session_id: String, identity: String, identity_name: String, crashed: bool },
    PresenceChanged { session_id: String, identity: String, identity_name: String, shown: bool },
    HandoffStarted { notice: HandoffNotice },
    /// `result` is None when the handoff failed; `error` then says why.
    HandoffEnded { session_id: String, result: Option<HandoffResult>, error: Option<String> },
    Log { level: LogLevel, message: String },
    /// The sync state of a profile changed.
    SyncChanged { identity: String },
    /// Some core events were missed; re-read sessions and handoff state.
    Resync,
    /// A browser download ended. `run`: the run key of the conversation or task run that used the
    /// browser when it began; None for the person or an external agent.
    Download { session_id: String, run: Option<String>, path: String, state: DownloadState },
}

/// How a browser download ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Completed,
    Canceled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoreError {
    /// Stable kind for the UI: e.g. "kernel_not_found", "concurrency_limit", "no_license",
    /// "identity_in_use", "invalid_name"; "core" when unspecified.
    pub code: &'static str,
    pub message: String,
}

impl CoreError {
    pub fn new(m: impl Into<String>) -> Self {
        Self { code: "core", message: m.into() }
    }

    pub fn with_code(code: &'static str, m: impl Into<String>) -> Self {
        Self { code, message: m.into() }
    }
}

pub use burrowser_core::{types::CloudProfile, SyncChoice, SyncState};

/// How a profile's cloud sync stands, worded for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub state: SyncState,
    pub synced_at: Option<i64>,
    pub problem: Option<CoreError>,
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CoreError {}

/// The core calls this when a handoff reaches the front of the queue.
pub trait Notifier: Send + Sync {
    fn notify(&self, n: HandoffNotice);
}

/// Returns the kernel license token (cached).
#[async_trait]
pub trait LicenseProvider: Send + Sync {
    async fn token(&self) -> Result<String, CoreError>;
}

/// Where a live-view frame came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LiveSource {
    /// The page's screencast.
    Screencast,
    /// A single capture, taken while the screencast is quiet.
    Capture,
}

/// One picture of the page the agent is driving: a base64 JPEG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveFrame {
    pub jpeg_base64: String,
    pub source: LiveSource,
}

/// A running live view. Dropping it stops it.
#[async_trait]
pub trait LiveFrames: Send {
    /// The newest frame; None once the view ended (the browser closed).
    async fn next(&mut self) -> Option<LiveFrame>;
}

fn not_in_preview() -> CoreError {
    CoreError::with_code("unsupported", crate::i18n::tr("err.sync.preview", &[]))
}

#[async_trait]
pub trait CoreApi: Send + Sync {
    /// "preview" for the stand-in, "engine" for the real core, "unavailable" when the real
    /// core did not start.
    fn kind(&self) -> &'static str;
    /// Why the engine core did not start, in plain words.
    fn start_error(&self) -> Option<String> {
        None
    }
    async fn shutdown(&self);
    async fn open_identity(&self, identity: &str) -> Result<SessionInfo, CoreError>;
    async fn close_identity(&self, session_id: &str) -> Result<(), CoreError>;
    fn sessions(&self) -> Vec<SessionInfo>;
    fn identities(&self) -> Result<Vec<IdentityInfo>, CoreError>;
    /// Validates every setting first; the proxy password goes to the keychain.
    /// Also makes the profile's fingerprint, from the device library for some devices.
    async fn create_identity(&self, init: ProfileInit) -> Result<IdentityInfo, CoreError>;
    /// Imports a profile file: a new profile with the file's fingerprint, settings and data.
    /// A refused file leaves nothing behind.
    async fn import_identity(&self, path: &std::path::Path) -> Result<IdentityInfo, CoreError>;
    /// Writes the profile to one file, sign-ins and proxy password included. Only while its
    /// browser is closed.
    async fn export_identity(&self, _id: &str, _path: &std::path::Path) -> Result<(), CoreError> {
        Err(not_in_preview())
    }
    fn sync_status(&self, _id: &str) -> SyncStatus {
        SyncStatus { state: SyncState::Off, synced_at: None, problem: None }
    }
    /// Uploads the profile; when that fails sync stays off.
    async fn sync_enable(&self, _id: &str) -> Result<(), CoreError> {
        Err(not_in_preview())
    }
    /// Removes the cloud copy; the profile stays on every computer that has it.
    async fn sync_disable(&self, _id: &str) -> Result<(), CoreError> {
        Err(not_in_preview())
    }
    async fn sync_now(&self, _id: &str) -> Result<(), CoreError> {
        Err(not_in_preview())
    }
    async fn sync_resolve(&self, _id: &str, _keep: SyncChoice) -> Result<(), CoreError> {
        Err(not_in_preview())
    }
    /// The account's synced profiles, on this computer or not.
    async fn cloud_profiles(&self) -> Result<Vec<CloudProfile>, CoreError> {
        Ok(vec![])
    }
    async fn cloud_add(&self, _sync_id: &str) -> Result<IdentityInfo, CoreError> {
        Err(not_in_preview())
    }
    async fn cloud_remove(&self, _sync_id: &str) -> Result<(), CoreError> {
        Err(not_in_preview())
    }
    /// The devices a new profile can be (Android only when the engine can present one).
    fn device_choices(&self) -> Vec<Device>;
    /// "New fingerprint": a new device-based fingerprint for the device the profile has.
    /// Refused while its browser is open.
    async fn new_fingerprint(&self, id: &str) -> Result<(), CoreError>;
    fn rename_identity(&self, id: &str, name: &str) -> Result<(), CoreError>;
    /// Replaces the identity's groups (trimmed, repeats dropped); returns the identity.
    fn set_groups(&self, id: &str, groups: &[String]) -> Result<IdentityInfo, CoreError>;
    /// Lets the MCP server accept `token` for one conversation run, limited to these identity
    /// ids. The stand-in has no MCP server and ignores it.
    fn register_run_token(&self, _token: &str, _identity_ids: Vec<String>) {}
    fn revoke_run_token(&self, _token: &str) {}
    fn revoke_all_run_tokens(&self) {}
    fn delete_identity(&self, id: &str) -> Result<(), CoreError>;
    /// Also removes the cloud copy, first; when that fails nothing is deleted.
    async fn delete_identity_and_cloud_copy(&self, id: &str) -> Result<(), CoreError> {
        self.delete_identity(id)
    }
    fn handoff_clicked(&self, session_id: &str);
    fn handoff_done(&self);
    fn active_handoff(&self) -> Option<HandoffNotice>;
    fn queued_handoffs(&self) -> usize;
    fn subscribe(&self) -> broadcast::Receiver<CoreEvent>;
    fn mcp_url(&self) -> String;
    /// Whether the MCP server is actually serving (the stand-in does not).
    fn mcp_listening(&self) -> bool;

    // Browser management
    /// Opens (or reuses) the identity's browser for the person and shows its window.
    async fn open_identity_for_person(&self, id: &str) -> Result<SessionInfo, CoreError>;
    /// "Open the window" outside a handoff.
    async fn show_window(&self, session_id: &str) -> Result<(), CoreError>;
    /// Hides the window; the browser keeps running.
    async fn tuck_away(&self, session_id: &str) -> Result<(), CoreError>;
    /// A JPEG of the visible page, at most `max_width` wide. Never brings the window forward.
    async fn thumbnail(&self, session_id: &str, max_width: u32) -> Result<Vec<u8>, CoreError>;
    /// A live view of the page, `max_width` device pixels wide at most. Never brings the window
    /// forward and runs nothing in the page.
    async fn live_view(&self, _session_id: &str, _max_width: u32) -> Result<Box<dyn LiveFrames>, CoreError> {
        Err(CoreError::with_code("unsupported", crate::i18n::tr("err.live.unavailable", &[])))
    }
    async fn identity_detail(&self, id: &str) -> Result<IdentityDetail, CoreError>;
    /// The stored proxy password, so a proxy edit can keep it without reading the whole
    /// identity detail. None when there is none.
    /// An unreadable keychain is an error, never None: None would make an edit delete the
    /// saved password.
    fn proxy_password(&self, id: &str) -> Result<Option<String>, CoreError>;
    /// Applies on the next launch. The password goes to the keychain; a proxy without one
    /// deletes the saved one.
    fn set_proxy(&self, id: &str, proxy: Option<ProxyConfig>) -> Result<(), CoreError>;
    /// Asks where `proxy` comes out (not saved). A proxy that does not work is an
    /// `Ok(ProxyTestResult::Failed)`; an error means the settings themselves are not valid.
    async fn test_proxy(&self, proxy: ProxyConfig) -> Result<ProxyTestResult, CoreError>;
    /// http or https only.
    fn set_start_url(&self, id: &str, url: Option<String>) -> Result<(), CoreError>;
    /// Only while the browser is closed; keeps the fingerprint.
    async fn clear_browsing_data(&self, id: &str) -> Result<(), CoreError>;
    fn kernel_status(&self) -> KernelStatus;
}

pub type SharedCore = Arc<dyn CoreApi>;

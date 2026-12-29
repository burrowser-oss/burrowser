use serde::{Deserialize, Serialize};

/// Why a person is needed. `Manual` comes from the agent (request_human), `Posting` from the
/// posting gate (the agent tried to post), the others from page detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffKind {
    Captcha,
    Payment,
    Login,
    Manual,
    Posting,
}

impl HandoffKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HandoffKind::Captcha => "captcha",
            HandoffKind::Payment => "payment",
            HandoffKind::Login => "login",
            HandoffKind::Manual => "manual",
            HandoffKind::Posting => "posting",
        }
    }
}

/// How a handoff ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffResult {
    Resolved,
    Timeout,
    Closed,
    /// The agent's request went away (cancelled, client gone, MCP session ended).
    Cancelled,
}

impl HandoffResult {
    pub fn as_str(self) -> &'static str {
        match self {
            HandoffResult::Resolved => "resolved",
            HandoffResult::Timeout => "timeout",
            HandoffResult::Closed => "closed",
            HandoffResult::Cancelled => "cancelled",
        }
    }
}

/// What the shell shows to the person. A click on it goes to `Core::handoff_clicked`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffNotice {
    pub session_id: String,
    /// Identity id and name of the session ("" when the session is not known to the core).
    #[serde(default)]
    pub identity: String,
    #[serde(default)]
    pub identity_name: String,
    pub kind: HandoffKind,
    pub host: String,
    pub note: Option<String>,
}

pub const NOTICE_TITLE: &str = "Burrowser needs you";

impl HandoffNotice {
    /// Notification title.
    pub fn title(&self) -> &'static str {
        NOTICE_TITLE
    }

    /// Notification body: the agent's note for manual handoffs, the detected kind otherwise.
    pub fn body(&self) -> String {
        match self.kind {
            HandoffKind::Manual => format!(
                "{} ({})",
                self.note.as_deref().unwrap_or("Attention needed"),
                self.host
            ),
            kind => match &self.note {
                Some(n) => format!("{} on {}. {}", kind.as_str(), self.host, n),
                None => format!("{} on {}.", kind.as_str(), self.host),
            },
        }
    }
}

/// Who opened a browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OpenedBy {
    /// From the Burrowser window ("Open" on an identity).
    Person,
    /// Through MCP; `name` is the client's `clientInfo.name` from `initialize`, if it sent one.
    Agent { name: Option<String> },
}

/// A running browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// An agent working in a browser the person opened (its client name, or "agent").
    pub in_use_by: Option<String>,
    /// A handoff for this session is active or queued.
    pub needs_you: bool,
    /// Unix milliseconds.
    pub started_at: i64,
    /// Keys (`mcp::run_key`) of the conversation runs that opened or used this browser through
    /// their run token, oldest first.
    #[serde(default)]
    pub runs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyScheme {
    Http,
    Https,
    Socks5,
}

impl ProxyScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            ProxyScheme::Http => "http",
            ProxyScheme::Https => "https",
            ProxyScheme::Socks5 => "socks5",
        }
    }
}

/// Per-identity proxy, applied at the next launch. The password is kept in the secret store
/// (`SecretStore`, key `proxy:<identity id>`), never in identity files; reads give it back as
/// None (see `ProxySummary`). `Debug` never prints the password.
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
            .field("password", &redacted(self.password.as_deref()))
            .finish()
    }
}

/// Stands in for a secret in `Debug` output: `<redacted>` when set, `<none>` when not.
pub fn redacted(secret: Option<&str>) -> impl std::fmt::Debug {
    struct Redacted(bool);
    impl std::fmt::Debug for Redacted {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(if self.0 { "<redacted>" } else { "<none>" })
        }
    }
    Redacted(secret.is_some())
}

impl ProxyConfig {
    /// `scheme://host:port`, without credentials (for display and logs).
    pub fn server(&self) -> String {
        let host = if self.host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{}://{}:{}", self.scheme.as_str(), host, self.port)
    }
}

/// The device a profile presents to sites, chosen when it is made and kept in identity.json.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    /// Same as this computer (system, screen and hardware).
    #[default]
    Host,
    /// A Windows PC: a real one from the device library when it can be had, else one made up
    /// from common Windows hardware.
    Windows,
    /// A Mac: this Mac's own hardware. Offered and accepted only on a Mac, since elsewhere the
    /// kernel would answer with this computer's graphics, fonts and client hints.
    Mac,
    /// An Android phone: a real one from the device library or the built-in table. Needs a
    /// kernel with the mobile patches.
    Android,
}

/// Where a Windows or Android profile's device came from (kept in persona.json).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceOrigin {
    /// A real device from Burrowser's device library.
    #[serde(rename = "library")]
    Library,
    /// A real device from the table built into Burrowser (Android).
    #[serde(rename = "builtin")]
    BuiltIn,
    /// Made up from common hardware, because no real device could be had (Windows).
    #[serde(rename = "generated")]
    Generated,
}

impl Device {
    /// What the profile page calls it.
    pub fn label(self) -> &'static str {
        match self {
            Device::Host => "Same as this computer",
            Device::Windows => "Windows PC",
            Device::Mac => "Mac",
            Device::Android => "Android phone",
        }
    }
}

/// Everything a new profile can be created with. All of it is checked before anything is
/// written (see `Profiles::create_with`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInit {
    pub name: String,
    #[serde(default)]
    pub device: Device,
    #[serde(default)]
    pub proxy: Option<ProxyConfig>,
    /// http or https; empty means none.
    #[serde(default)]
    pub start_url: Option<String>,
    #[serde(default)]
    pub groups: Vec<String>,
}

impl ProfileInit {
    /// A profile with default settings: this computer's device, no proxy, no start page.
    pub fn named(name: &str) -> Self {
        ProfileInit { name: name.to_string(), device: Device::Host, proxy: None, start_url: None, groups: vec![] }
    }
}

impl From<&str> for ProfileInit {
    fn from(name: &str) -> Self {
        ProfileInit::named(name)
    }
}

impl From<&String> for ProfileInit {
    fn from(name: &String) -> Self {
        ProfileInit::named(name)
    }
}

/// A saved proxy as callers outside the core see it: whether a password is saved, never the
/// password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxySummary {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub has_password: bool,
    /// The secret store could not be read (keychain locked, access denied): whether a password
    /// is saved is unknown. `has_password` is false then.
    #[serde(default)]
    pub password_unreadable: bool,
}

/// Where a proxy's traffic comes out, from a geo endpoint reached through it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExitGeo {
    pub ip: String,
    /// Full country name, e.g. "Portugal"; empty when the endpoint omits it.
    pub country: String,
    /// ISO 3166-1 alpha-2, e.g. "PT".
    pub country_code: String,
    /// Empty when the endpoint omits it.
    pub city: String,
    /// IANA name, e.g. "Europe/Lisbon".
    pub timezone: String,
    /// Languages spoken there, most common first (BCP 47, e.g. "pt-PT"); may be empty.
    #[serde(default)]
    pub languages: Vec<String>,
}

/// Why a proxy test failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyFailure {
    /// The proxy could not be reached (refused, unknown host) or could not reach the endpoint.
    CannotConnect,
    /// The proxy wants a user name and password, or refused the ones given.
    AuthFailed,
    Timeout,
    /// The proxy could not be blamed, but Burrowser could not look up its location: no
    /// endpoint answered with one (or none is set up).
    LookupFailed,
}

/// The outcome of "Test proxy". `message` is plain text for the person and never contains the
/// password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ProxyTestResult {
    #[serde(rename_all = "camelCase")]
    Ok { exit: ExitGeo, latency_ms: u64 },
    #[serde(rename_all = "camelCase")]
    Failed { reason: ProxyFailure, message: String },
}

/// What the identity looks like to sites, as its next launch would present it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonaSummary {
    /// "macOS", "Windows" or "Linux".
    pub os: String,
    /// Kernel version, if known (see `KernelStatus`).
    pub browser_version: Option<String>,
    /// "1512x982", if the host screen is known.
    pub screen: Option<String>,
    pub language: Option<String>,
    pub timezone: Option<String>,
    pub hardware_concurrency: u32,
    pub device_memory_gb: Option<f64>,
    /// Where `timezone` and `language` come from.
    pub geo_source: GeoSource,
    /// "Lisbon, Portugal": the place of the exit they follow; None for `Computer`, and for
    /// `Proxy` before the first launch has looked it up (then `timezone` and `language` are
    /// None too).
    pub geo_place: Option<String>,
    /// The device the profile presents: "Same as this computer", "Windows PC", "Mac",
    /// "Android phone (SM-S918U)".
    #[serde(default)]
    pub device: String,
    /// The WebGL renderer sites see; None when it is this computer's own.
    #[serde(default)]
    pub gpu: Option<String>,
    /// The Chrome major in the user agent; None when the kernel reports its own.
    #[serde(default)]
    pub ua_major: Option<u32>,
    /// Set when the profile claims another system than this computer runs: what still comes
    /// from this computer.
    #[serde(default)]
    pub device_note: Option<String>,
    /// The device chosen for the profile.
    #[serde(default)]
    pub device_id: Device,
    /// Where its device came from; None for this computer and a Mac.
    #[serde(default)]
    pub device_origin: Option<DeviceOrigin>,
}

/// Where a profile's time zone, language and WebRTC address come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GeoSource {
    /// The proxy's exit.
    Proxy,
    /// This computer's own internet connection (no proxy).
    Network,
    /// This computer's settings: no proxy and no answer from the location service.
    Computer,
}

impl ExitGeo {
    /// "Lisbon, Portugal", "Portugal", or the country code; None when the answer named no place.
    pub fn place(&self) -> Option<String> {
        let country = if self.country.is_empty() { &self.country_code } else { &self.country };
        match (self.city.is_empty(), country.is_empty()) {
            (false, false) => Some(format!("{}, {country}", self.city)),
            (false, true) => Some(self.city.clone()),
            (true, false) => Some(country.clone()),
            (true, true) => None,
        }
    }
}

/// A site (registrable domain) with cookies in the identity's browser. Cookie values are never
/// read out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteInfo {
    pub site: String,
    pub cookie_count: u32,
    /// Not available from CDP (cookies carry no access time); always None in v1.
    pub last_seen: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityDetail {
    pub info: IdentityInfo,
    pub persona: PersonaSummary,
    pub proxy: Option<ProxySummary>,
    pub start_url: Option<String>,
    /// Size of the identity's browser data on disk.
    pub disk_bytes: u64,
    /// From the running browser; empty with `sites_known == false` when it is not running.
    pub signed_in_sites: Vec<SiteInfo>,
    pub sites_known: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelStatus {
    pub path: String,
    pub found: bool,
    pub version: Option<String>,
    /// Whether the kernel accepted `Browser.fpSetWindowPresence` at its last launch; None if it
    /// was never launched.
    pub supports_presence: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityInfo {
    pub id: String,
    pub name: String,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Unix milliseconds.
    pub last_used_at: Option<i64>,
    /// Groups the person put it in (plain names); empty when none.
    #[serde(default)]
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// Events for the shell and UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CoreEvent {
    SessionOpened { session: SessionInfo },
    /// url, title, shown or needs_you changed (debounced 500 ms per session).
    SessionUpdated(SessionInfo),
    /// `crashed`: the kernel process died or the page target crashed or went away; false
    /// when the session was closed on purpose.
    SessionClosed { session_id: String, identity: String, identity_name: String, crashed: bool },
    PresenceChanged { session_id: String, identity: String, identity_name: String, shown: bool },
    HandoffStarted { notice: HandoffNotice },
    HandoffEnded { session_id: String, result: Option<HandoffResult>, error: Option<String> },
    Log { level: LogLevel, message: String },
    /// The sync state of a profile changed (see `Core::sync_status`).
    SyncChanged { identity: String },
    /// A browser download ended. `run`: the key of the conversation run that used the browser
    /// when the download began (see `mcp::run_key`); None for the person or an external agent.
    /// `path`: where Chromium saved it (for a canceled one, where it would have).
    Download { session_id: String, run: Option<String>, path: std::path::PathBuf, state: DownloadState },
}

/// A profile in the account's cloud.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudProfile {
    pub sync_id: String,
    pub name: String,
    /// Bytes; None when nothing was uploaded yet.
    pub size: Option<u64>,
    pub uploaded_at: Option<String>,
    /// Its id here, when this computer has it.
    pub local_id: Option<String>,
}

/// How a browser download ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Completed,
    Canceled,
}

/// Whether a session that ended by itself is reported as crashed (`SessionClosed.crashed`).
/// `page_gone`: `Some(crashed)` when the page went away first; `conn_closed`: the CDP
/// connection closed; `exited_cleanly`: the kernel's exit status if it has exited.
/// A page closed by the person is not a crash; a renderer crash is. When the connection closed
/// (the kernel went away) or the process exited first, the exit status decides: status 0 (the
/// person quit the browser) is not a crash, anything else or unknown is.
pub fn session_end_crashed(page_gone: Option<bool>, conn_closed: bool, exited_cleanly: Option<bool>) -> bool {
    match page_gone {
        Some(true) => true,
        Some(false) if !conn_closed => false,
        _ => !exited_cleanly.unwrap_or(false),
    }
}

/// Shows a handoff notice to the person (toast). A click on it goes to `Core::handoff_clicked`.
/// A panicking notifier does not wedge the handoff queue.
pub trait Notifier: Send + Sync {
    fn notify(&self, n: HandoffNotice);
}

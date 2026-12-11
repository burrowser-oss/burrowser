//! Stand-in for `burrowser-core` while the real engine is being built. It keeps identities in
//! a JSON file, opens pretend browsers (no kernel, no MCP server) that show placeholder pages,
//! and runs a handoff queue with the same rules as the real coordinator: one handoff at a
//! time, the next one is announced when the current one ends.

use crate::core_api::*;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// Placeholder pages of fictional sites; the thumbnails are rendered from local HTML.
pub struct PreviewPage {
    pub url: &'static str,
    pub title: &'static str,
    pub jpeg: &'static [u8],
}

pub const PAGES: &[PreviewPage] = &[
    PreviewPage { url: "https://mail.larkmail.example/inbox", title: "Inbox (3) - Larkmail", jpeg: include_bytes!("../../ui/src/assets/preview/mail.jpg") },
    PreviewPage { url: "https://fernway.example/checkout", title: "Checkout - Fernway Outfitters", jpeg: include_bytes!("../../ui/src/assets/preview/shop.jpg") },
    PreviewPage { url: "https://skylark.example/flights/LIS-HND", title: "Lisbon to Tokyo - Skylark Travel", jpeg: include_bytes!("../../ui/src/assets/preview/travel.jpg") },
    PreviewPage { url: "https://notebook.example/team/quarterly-planning", title: "Quarterly planning - Notebook", jpeg: include_bytes!("../../ui/src/assets/preview/docs.jpg") },
    PreviewPage { url: "https://app.cobaltcrm.example/signin", title: "Sign in - Cobalt CRM", jpeg: include_bytes!("../../ui/src/assets/preview/login.jpg") },
    PreviewPage { url: "https://morningledger.example/", title: "The Morning Ledger", jpeg: include_bytes!("../../ui/src/assets/preview/news.jpg") },
];

const SITES: &[(&str, u32)] = &[
    ("larkmail.example", 14),
    ("github.com", 22),
    ("linkedin.com", 31),
    ("fernway.example", 9),
    ("notebook.example", 12),
    ("skylark.example", 7),
    ("cobaltcrm.example", 18),
    ("google.com", 41),
];

/// Per-identity settings the stand-in keeps (the proxy password lives in the SecretStore).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Extra {
    proxy: Option<ProxyConfig>,
    start_url: Option<String>,
    #[serde(default)]
    device: Device,
    /// Set by "Clear browsing data".
    cleared_at: Option<i64>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    identities: Vec<IdentityInfo>,
    #[serde(default)]
    extras: HashMap<String, Extra>,
}

struct Inner {
    identities: Vec<IdentityInfo>,
    extras: HashMap<String, Extra>,
    sessions: Vec<SessionInfo>,
    active: Option<HandoffNotice>,
    queue: VecDeque<HandoffNotice>,
}

impl Inner {
    fn needs_you(&self, session_id: &str) -> bool {
        self.active.iter().chain(self.queue.iter()).any(|n| n.session_id == session_id)
    }

    fn with_needs(&self, s: &SessionInfo) -> SessionInfo {
        SessionInfo { needs_you: self.needs_you(&s.id), ..s.clone() }
    }
}

pub struct FakeCore {
    inner: Mutex<Inner>,
    file: Option<PathBuf>,
    notifier: Arc<dyn Notifier>,
    secrets: Arc<dyn SecretStore>,
    events: broadcast::Sender<CoreEvent>,
    mcp_url: String,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn hash(s: &str) -> u32 {
    let mut h: u32 = 0x811c9dc5;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    h
}

/// The stand-in's proxy checks: a bare host, a port, and a password only with a user name.
fn check_proxy(p: ProxyConfig) -> Result<ProxyConfig, CoreError> {
    let host = p.host.trim().to_string();
    if host.is_empty() || host.contains(['/', ' ', '@']) {
        return Err(CoreError::with_code("invalid_proxy", "Enter the proxy host without a scheme or path, for example proxy.example.com."));
    }
    if p.port == 0 {
        return Err(CoreError::with_code("invalid_proxy", "Enter the proxy port, a number from 1 to 65535."));
    }
    let username = p.username.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    let password = p.password.filter(|pw| !pw.is_empty());
    if password.is_some() && username.is_none() {
        return Err(CoreError::with_code("invalid_input", "enter the proxy user name that goes with the password"));
    }
    Ok(ProxyConfig { host, username, password, ..p })
}

/// A start page: http or https with a host; empty means none.
fn check_start_url(url: Option<String>) -> Result<Option<String>, CoreError> {
    let url = url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    if let Some(u) = &url {
        let ok = (u.starts_with("https://") || u.starts_with("http://")) && host_of(u).is_some();
        if !ok {
            return Err(CoreError::with_code("invalid_url", "Use a web address that starts with https:// or http://."));
        }
    }
    Ok(url)
}

fn secret_key(id: &str) -> String {
    crate::secrets::identity_secret_key(id, "proxy-password")
}

/// Secrets kept in memory (tests and the stand-in without a keychain).
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>, CoreError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), CoreError> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

/// The kernel line Burrowser ships (v158) when the real version is not known yet.
pub const PREVIEW_KERNEL_VERSION: &str = "158.0.8127.37";

/// What this computer looks like to a site; every identity matches it.
pub fn host_persona() -> PersonaSummary {
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        o => o,
    };
    let language = std::env::var("LANG")
        .ok()
        .and_then(|l| l.split('.').next().map(|l| l.replace('_', "-")))
        .filter(|l| l.len() >= 2 && l != "C" && l != "POSIX")
        .unwrap_or_else(|| "en-US".into());
    PersonaSummary {
        os: os.into(),
        browser_version: Some(PREVIEW_KERNEL_VERSION.into()),
        screen: Some(if cfg!(target_os = "macos") { "1512x982".into() } else { "1920x1080".into() }),
        language: Some(language),
        timezone: Some(host_timezone()),
        hardware_concurrency: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8),
        device_memory_gb: Some(8.0),
        geo_source: GeoSource::Computer,
        geo_place: None,
        device: "Same as this computer".into(),
        gpu: None,
        ua_major: Some(158),
        device_note: None,
        device_id: Device::Host,
        device_origin: None,
    }
}

/// The devices the stand-in offers: a Mac only on a Mac (the engine's rule), Android always.
fn device_choices() -> Vec<Device> {
    if cfg!(target_os = "macos") {
        vec![Device::Host, Device::Windows, Device::Mac, Device::Android]
    } else {
        vec![Device::Host, Device::Windows, Device::Android]
    }
}

/// What a stand-in profile of this device looks like (the real core reads the profile's own
/// fingerprint; these are the built-in table's and the SDK's common values).
fn device_persona(device: Device) -> PersonaSummary {
    let host = host_persona();
    let this_os = host.os.clone();
    let note = |os: &str, text: &str| (this_os != os).then(|| text.to_string());
    match device {
        Device::Host => host,
        Device::Windows => PersonaSummary {
            os: "Windows".into(),
            screen: Some("1536x864".into()),
            hardware_concurrency: 8,
            device_memory_gb: Some(8.0),
            device: "Windows PC".into(),
            device_id: Device::Windows,
            device_origin: Some(DeviceOrigin::Generated),
            gpu: Some("ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11-31.0.15.3699)".into()),
            device_note: note("Windows", "This profile looks like a Windows PC. Fonts and some graphics details still come from this computer."),
            ..host
        },
        Device::Mac => PersonaSummary {
            os: "macOS".into(),
            device: "Mac".into(),
            device_id: Device::Mac,
            device_note: note("macOS", "This profile looks like a Mac. Its screen, hardware, fonts and graphics still come from this computer."),
            ..host
        },
        Device::Android => PersonaSummary {
            os: "Android".into(),
            screen: Some("384x824".into()),
            hardware_concurrency: 8,
            device_memory_gb: Some(8.0),
            device: "Android phone (SM-S918U)".into(),
            device_id: Device::Android,
            device_origin: Some(DeviceOrigin::Builtin),
            gpu: Some("ANGLE (Qualcomm, Adreno (TM) 740, OpenGL ES 3.2)".into()),
            device_note: Some("This profile looks like an Android phone. Fonts and some graphics details still come from this computer.".into()),
            ..host
        },
    }
}

/// Where a stand-in proxy comes out, picked from its host.
fn stand_in_exit(host: &str) -> ExitGeo {
    const EXITS: &[(&str, &str, &str, &str, &str)] = &[
        ("Portugal", "PT", "Lisbon", "Europe/Lisbon", "pt-PT"),
        ("Japan", "JP", "Tokyo", "Asia/Tokyo", "ja-JP"),
        ("United States", "US", "Los Angeles", "America/Los_Angeles", "en-US"),
        ("Germany", "DE", "Frankfurt am Main", "Europe/Berlin", "de-DE"),
    ];
    let h = hash(host);
    let (country, code, city, tz, lang) = EXITS[h as usize % EXITS.len()];
    ExitGeo {
        ip: format!("203.0.113.{}", 1 + h % 250),
        country: country.into(),
        country_code: code.into(),
        city: city.into(),
        timezone: tz.into(),
        languages: vec![lang.into()],
    }
}

/// The persona of a profile, with time zone and language from its stand-in proxy's exit.
fn persona_for(proxy: Option<&ProxyConfig>, device: Device) -> PersonaSummary {
    let host = device_persona(device);
    let Some(p) = proxy else { return host };
    let exit = stand_in_exit(&p.host);
    PersonaSummary {
        language: exit.languages.first().cloned(),
        timezone: Some(exit.timezone.clone()),
        geo_source: GeoSource::Proxy,
        geo_place: Some(format!("{}, {}", exit.city, exit.country)),
        ..host
    }
}

/// Like the engine, a profile whose proxy cannot be reached is not opened (stand-in: hosts
/// starting with `down.`).
fn stand_in_refusal(name: &str, proxy: Option<&ProxyConfig>) -> Result<(), CoreError> {
    match proxy {
        Some(p) if p.host.starts_with("down.") => Err(CoreError::with_code(
            "proxy_unreachable",
            format!(
                "Couldn't reach the proxy for {name} at {}:{}, so its browser wasn't opened. Check that the proxy is running, or change it in the profile's proxy settings.",
                p.host, p.port
            ),
        )),
        _ => Ok(()),
    }
}

fn host_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        if !tz.trim().is_empty() {
            return tz.trim_start_matches(':').to_string();
        }
    }
    #[cfg(unix)]
    if let Ok(p) = std::fs::read_link("/etc/localtime") {
        let p = p.to_string_lossy();
        if let Some(i) = p.find("zoneinfo/") {
            return p[i + "zoneinfo/".len()..].to_string();
        }
    }
    "UTC".into()
}

/// The kernel as the shell would hand it to the real core (see [`crate::kernel::choose`]).
pub fn host_kernel_status() -> KernelStatus {
    let (path, source) = crate::kernel::choose(&crate::kernel::kernels_data_dir());
    let found = path.as_deref().is_some_and(|p| p.is_file());
    let version = match (&path, found) {
        (Some(p), true) => bundle_version(p).or_else(|| Some(PREVIEW_KERNEL_VERSION.into())),
        _ => None,
    };
    KernelStatus {
        found,
        version,
        path: path.map(|p| p.to_string_lossy().into_owned()),
        supports_presence: None,
        source: Some(source.as_str().into()),
    }
}

/// CFBundleShortVersionString from the app bundle around a macOS binary.
fn bundle_version(bin: &std::path::Path) -> Option<String> {
    let plist = bin.parent()?.parent()?.join("Info.plist");
    let text = std::fs::read_to_string(plist).ok()?;
    let i = text.find("<key>CFBundleShortVersionString</key>")?;
    let rest = &text[i..];
    let a = rest.find("<string>")? + "<string>".len();
    let b = rest[a..].find("</string>")?;
    Some(rest[a..a + b].trim().to_string())
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty())
}

fn page_for(url: &str) -> Option<&'static PreviewPage> {
    let host = host_of(url)?;
    PAGES.iter().find(|p| host_of(p.url) == Some(host)).or_else(|| Some(&PAGES[(hash(host) as usize) % PAGES.len()]))
}

/// The stand-in's live view: the preview page's picture when the view starts and after each
/// navigation (no frames for a blank page); it ends when the browser closes.
struct FakeLiveView {
    session_id: String,
    events: broadcast::Receiver<CoreEvent>,
    /// The url when the view started, until it was looked at.
    first: Option<Option<String>>,
    last: Option<String>,
}

impl FakeLiveView {
    fn frame_for(&mut self, url: Option<String>) -> Option<LiveFrame> {
        let url = url.unwrap_or_default();
        if self.last.as_deref() == Some(url.as_str()) {
            return None;
        }
        self.last = Some(url.clone());
        let page = page_for(&url)?;
        use base64::Engine;
        Some(LiveFrame { jpeg_base64: base64::engine::general_purpose::STANDARD.encode(page.jpeg), source: LiveSource::Capture })
    }
}

#[async_trait]
impl LiveFrames for FakeLiveView {
    async fn next(&mut self) -> Option<LiveFrame> {
        if let Some(url) = self.first.take() {
            if let Some(f) = self.frame_for(url) {
                return Some(f);
            }
        }
        loop {
            match self.events.recv().await {
                Ok(CoreEvent::SessionUpdated { session } | CoreEvent::SessionOpened { session }) if session.id == self.session_id => {
                    if let Some(f) = self.frame_for(session.url) {
                        return Some(f);
                    }
                }
                Ok(CoreEvent::SessionClosed { session_id, .. }) if session_id == self.session_id => return None,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

impl FakeCore {
    /// `file`: where identities persist (None keeps them in memory).
    pub fn new(file: Option<PathBuf>, port: u16, notifier: Arc<dyn Notifier>) -> Self {
        Self::with_secrets(file, port, notifier, Arc::new(MemorySecrets::default()))
    }

    pub fn with_secrets(file: Option<PathBuf>, port: u16, notifier: Arc<dyn Notifier>, secrets: Arc<dyn SecretStore>) -> Self {
        let text = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
        let saved: Saved = text
            .as_deref()
            .and_then(|s| {
                serde_json::from_str::<Saved>(s)
                    .ok()
                    // files from earlier builds hold just the list
                    .or_else(|| serde_json::from_str::<Vec<IdentityInfo>>(s).ok().map(|identities| Saved { identities, ..Default::default() }))
            })
            .unwrap_or_default();
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Mutex::new(Inner { identities: saved.identities, extras: saved.extras, sessions: vec![], active: None, queue: VecDeque::new() }),
            file,
            notifier,
            secrets,
            events,
            mcp_url: format!("http://127.0.0.1:{port}/mcp"),
        }
    }

    fn save(&self) {
        let Some(f) = &self.file else { return };
        let saved = {
            let g = self.inner.lock().unwrap();
            Saved { identities: g.identities.clone(), extras: g.extras.clone() }
        };
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(f, serde_json::to_string_pretty(&saved).unwrap_or_default());
    }

    fn emit(&self, e: CoreEvent) {
        let _ = self.events.send(e);
    }

    fn emit_updated(&self, session_id: &str) {
        let s = {
            let g = self.inner.lock().unwrap();
            g.sessions.iter().find(|s| s.id == session_id).map(|s| g.with_needs(s))
        };
        if let Some(session) = s {
            self.emit(CoreEvent::SessionUpdated { session });
        }
    }

    /// A conversation run (its run key) used this browser, as the MCP server would note it.
    pub fn note_run(&self, session_id: &str, run: &str) {
        let added = {
            let mut g = self.inner.lock().unwrap();
            match g.sessions.iter_mut().find(|s| s.id == session_id) {
                Some(s) if !s.runs.iter().any(|r| r == run) => {
                    s.runs.push(run.to_string());
                    true
                }
                _ => false,
            }
        };
        if added {
            self.emit_updated(session_id);
        }
    }

    /// Queues a handoff the way the MCP server would after a detection or `request_human`.
    pub fn simulate_handoff(&self, mut notice: HandoffNotice) {
        let start = {
            let mut g = self.inner.lock().unwrap();
            if let Some(s) = g.sessions.iter().find(|s| s.id == notice.session_id) {
                notice.identity = s.identity.clone();
                notice.identity_name = s.identity_name.clone();
            }
            if g.active.is_none() {
                g.active = Some(notice.clone());
                true
            } else {
                g.queue.push_back(notice.clone());
                false
            }
        };
        self.emit_updated(&notice.session_id);
        if start {
            self.notifier.notify(notice.clone());
            self.emit(CoreEvent::HandoffStarted { notice });
        }
    }

    /// The agent moved to another page (the stand-in has no real pages).
    pub fn simulate_navigate(&self, session_id: &str, url: &str) {
        let changed = {
            let mut g = self.inner.lock().unwrap();
            match g.sessions.iter_mut().find(|s| s.id == session_id) {
                Some(s) => {
                    let page = page_for(url);
                    s.url = Some(url.to_string());
                    s.title = page.filter(|p| p.url == url).map(|p| p.title.to_string()).or_else(|| host_of(url).map(str::to_string));
                    true
                }
                None => false,
            }
        };
        if changed {
            self.emit_updated(session_id);
        }
    }

    fn set_shown(&self, session_id: &str, shown: bool) -> bool {
        let changed = {
            let mut g = self.inner.lock().unwrap();
            match g.sessions.iter_mut().find(|s| s.id == session_id) {
                Some(s) if s.shown != shown => {
                    s.shown = shown;
                    Some((s.identity.clone(), s.identity_name.clone()))
                }
                Some(_) => None,
                None => return false,
            }
        };
        if let Some((identity, identity_name)) = changed {
            self.emit(CoreEvent::PresenceChanged { session_id: session_id.into(), identity, identity_name, shown });
            self.emit_updated(session_id);
        }
        true
    }

    /// `key`: a lowercase name or an id, as `launch` takes it.
    fn check_proxy_reachable(&self, key: &str) -> Result<(), CoreError> {
        let g = self.inner.lock().unwrap();
        let Some(ident) = g.identities.iter().find(|i| i.name.to_lowercase() == key || i.id == key) else { return Ok(()) };
        stand_in_refusal(&ident.name, g.extras.get(&ident.id).and_then(|e| e.proxy.as_ref()))
    }

    fn launch(&self, key: &str, opened_by: OpenedBy, shown: bool) -> SessionInfo {
        let session = {
            let mut g = self.inner.lock().unwrap();
            let ident = g.identities.iter_mut().find(|i| i.name.to_lowercase() == key || i.id == key).expect("identity exists");
            ident.last_used_at = Some(now());
            let (id, name) = (ident.id.clone(), ident.name.clone());
            let start = g.extras.get(&id).and_then(|e| e.start_url.clone());
            // the start page is for the person; agents go straight to the page they need
            let (url, title) = match (&opened_by, start) {
                (OpenedBy::Agent { .. }, _) => ("about:blank".to_string(), None),
                (OpenedBy::Person, Some(u)) => (u.clone(), page_for(&u).filter(|p| p.url == u).map(|p| p.title.to_string()).or_else(|| host_of(&u).map(str::to_string))),
                (OpenedBy::Person, None) => {
                    let p = &PAGES[(hash(&id) as usize) % PAGES.len()];
                    (p.url.to_string(), Some(p.title.to_string()))
                }
            };
            let session = SessionInfo {
                id: format!("s-{}", uuid::Uuid::new_v4().simple()),
                identity: id,
                identity_name: name,
                shown,
                url: Some(url),
                title,
                opened_by,
                in_use_by: None,
                needs_you: false,
                started_at: now(),
                runs: vec![],
            };
            g.sessions.push(session.clone());
            session
        };
        self.save();
        self.emit(CoreEvent::SessionOpened { session: session.clone() });
        session
    }

    fn running(&self, identity_id: &str) -> Option<SessionInfo> {
        let g = self.inner.lock().unwrap();
        g.sessions.iter().find(|s| s.identity == identity_id).map(|s| g.with_needs(s))
    }

    /// Like the real core: every setting is checked first, the password goes to the secrets
    /// before the profile appears, and nothing is created when any of it is refused.
    pub fn create(&self, init: ProfileInit) -> Result<IdentityInfo, CoreError> {
        let name = init.name.trim().to_string();
        if name.is_empty() {
            return Err(CoreError::with_code("invalid_name", "Give the profile a name."));
        }
        if !device_choices().contains(&init.device) {
            return Err(CoreError::with_code("device_unavailable", "A Mac profile can be made only on a Mac. Choose Windows PC or Same as this computer."));
        }
        let proxy = init.proxy.map(check_proxy).transpose()?;
        let start_url = check_start_url(init.start_url)?;
        let groups = burrowser_core::engine::profiles::normalize_groups(&init.groups)
            .map_err(|e| CoreError::with_code("invalid_input", e.to_string()))?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let info = {
            let mut g = self.inner.lock().unwrap();
            if let Some(dup) = g.identities.iter().find(|i| i.name.to_lowercase() == name.to_lowercase()) {
                return Err(CoreError::with_code("invalid_name", format!("You already have a profile called {}.", dup.name)));
            }
            if let Some(pw) = proxy.as_ref().and_then(|p| p.password.as_deref()) {
                self.secrets.set(&secret_key(&id), pw)?;
            }
            let info = IdentityInfo { id: id.clone(), name, created_at: now(), last_used_at: None, groups };
            g.identities.push(info.clone());
            if proxy.is_some() || start_url.is_some() || init.device != Device::Host {
                let e = g.extras.entry(id).or_default();
                e.proxy = proxy.map(|p| ProxyConfig { password: None, ..p });
                e.start_url = start_url;
                e.device = init.device;
            }
            info
        };
        self.save();
        Ok(info)
    }

    /// A few browsers for trying the Browsers screen without an agent (BURROWSER_PREVIEW_DEMO=1).
    pub fn seed_demo(&self) {
        for name in ["Work", "Shopping", "Travel"] {
            let _ = self.create(name.into());
        }
        let ids = self.identities().unwrap_or_default();
        let find = |n: &str| ids.iter().find(|i| i.name == n).map(|i| i.id.clone());
        if let Some(id) = find("Work") {
            let s = self.launch(&id, OpenedBy::Agent { name: Some("claude-code".into()) }, false);
            self.simulate_navigate(&s.id, PAGES[0].url);
        }
        if let Some(id) = find("Shopping") {
            let s = self.launch(&id, OpenedBy::Agent { name: Some("codex".into()) }, false);
            self.simulate_navigate(&s.id, PAGES[1].url);
            self.simulate_handoff(HandoffNotice { session_id: s.id, identity: String::new(), identity_name: String::new(), kind: HandoffKind::Payment, host: "fernway.example".into(), note: None });
        }
        if let Some(id) = find("Travel") {
            let s = self.launch(&id, OpenedBy::Person, true);
            self.simulate_navigate(&s.id, PAGES[2].url);
        }
    }
}

#[async_trait]
impl CoreApi for FakeCore {
    fn kind(&self) -> &'static str {
        "preview"
    }

    async fn shutdown(&self) {
        self.inner.lock().unwrap().sessions.clear();
    }

    async fn create_identity(&self, init: ProfileInit) -> Result<IdentityInfo, CoreError> {
        self.create(init)
    }

    /// Reads only the manifest's name and groups; nothing is unpacked.
    async fn import_identity(&self, path: &std::path::Path) -> Result<IdentityInfo, CoreError> {
        let imported = burrowser_core::engine::import::read_profile_file(path, "158")
            .map_err(|e| CoreError::with_code("invalid_input", e.to_string()))?;
        self.create(ProfileInit { groups: imported.init.groups, ..ProfileInit::from(imported.init.name.as_str()) })
    }

    /// Like the engine: a Mac only on a Mac.
    fn device_choices(&self) -> Vec<Device> {
        device_choices()
    }

    /// Nothing to regenerate in the stand-in; refused while open, like the engine.
    async fn new_fingerprint(&self, id: &str) -> Result<(), CoreError> {
        if !self.inner.lock().unwrap().identities.iter().any(|i| i.id == id) {
            return Err(CoreError::with_code("unknown_identity", "That profile no longer exists."));
        }
        if self.running(id).is_some() {
            return Err(CoreError::with_code("identity_in_use", "Close this profile's browser first, then get a new fingerprint."));
        }
        Ok(())
    }

    async fn open_identity(&self, identity: &str) -> Result<SessionInfo, CoreError> {
        let key = identity.trim().to_lowercase();
        let existing = {
            let g = self.inner.lock().unwrap();
            g.sessions.iter().find(|s| s.identity_name.to_lowercase() == key).map(|s| g.with_needs(s))
        };
        if let Some(s) = existing {
            return Ok(s);
        }
        let exists = self.inner.lock().unwrap().identities.iter().any(|i| i.name.to_lowercase() == key);
        if !exists {
            self.create(identity.into())?;
        }
        self.check_proxy_reachable(&key)?;
        Ok(self.launch(&key, OpenedBy::Agent { name: None }, false))
    }

    async fn close_identity(&self, session_id: &str) -> Result<(), CoreError> {
        // the session's handoffs go with it; if it held the active one, the next queued starts
        let (removed, ended, next) = {
            let mut g = self.inner.lock().unwrap();
            let pos = g.sessions.iter().position(|s| s.id == session_id);
            let removed = pos.map(|p| g.sessions.remove(p));
            g.queue.retain(|n| n.session_id != session_id);
            let ended = g.active.as_ref().is_some_and(|a| a.session_id == session_id);
            let next = if ended {
                g.active = g.queue.pop_front();
                g.active.clone()
            } else {
                None
            };
            (removed, ended, next)
        };
        let Some(s) = removed else {
            return Err(CoreError::with_code("unknown_session", "That browser is no longer open."));
        };
        if ended {
            self.emit(CoreEvent::HandoffEnded { session_id: s.id.clone(), result: Some(HandoffResult::Closed), error: None });
        }
        self.emit(CoreEvent::SessionClosed { session_id: s.id, identity: s.identity, identity_name: s.identity_name, crashed: false });
        if let Some(n) = next {
            self.notifier.notify(n.clone());
            self.emit(CoreEvent::HandoffStarted { notice: n });
        }
        Ok(())
    }

    fn sessions(&self) -> Vec<SessionInfo> {
        let g = self.inner.lock().unwrap();
        g.sessions.iter().map(|s| g.with_needs(s)).collect()
    }

    fn identities(&self) -> Result<Vec<IdentityInfo>, CoreError> {
        Ok(self.inner.lock().unwrap().identities.clone())
    }


    fn rename_identity(&self, id: &str, name: &str) -> Result<(), CoreError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(CoreError::with_code("invalid_name", "Give the profile a name."));
        }
        let renamed: Vec<String> = {
            let mut g = self.inner.lock().unwrap();
            if g.identities.iter().any(|i| i.id != id && i.name.to_lowercase() == name.to_lowercase()) {
                return Err(CoreError::with_code("invalid_name", format!("You already have a profile called {name}.")));
            }
            let ident = g
                .identities
                .iter_mut()
                .find(|i| i.id == id)
                .ok_or_else(|| CoreError::with_code("unknown_identity", "That profile no longer exists."))?;
            ident.name = name.to_string();
            g.sessions
                .iter_mut()
                .filter(|s| s.identity == id)
                .map(|s| {
                    s.identity_name = name.to_string();
                    s.id.clone()
                })
                .collect()
        };
        self.save();
        for sid in renamed {
            self.emit_updated(&sid);
        }
        Ok(())
    }

    fn set_groups(&self, id: &str, groups: &[String]) -> Result<IdentityInfo, CoreError> {
        let groups = burrowser_core::engine::profiles::normalize_groups(groups)
            .map_err(|e| CoreError::with_code("invalid_input", e.to_string()))?;
        let info = {
            let mut g = self.inner.lock().unwrap();
            let ident = g
                .identities
                .iter_mut()
                .find(|i| i.id == id)
                .ok_or_else(|| CoreError::with_code("unknown_identity", "That profile no longer exists."))?;
            ident.groups = groups;
            ident.clone()
        };
        self.save();
        Ok(info)
    }

    fn delete_identity(&self, id: &str) -> Result<(), CoreError> {
        {
            let mut g = self.inner.lock().unwrap();
            let pos = g
                .identities
                .iter()
                .position(|i| i.id == id)
                .ok_or_else(|| CoreError::with_code("unknown_identity", "That profile no longer exists."))?;
            let name = g.identities[pos].name.clone();
            if g.sessions.iter().any(|s| s.identity == id) {
                return Err(CoreError::with_code("identity_in_use", format!("{name} has a browser open. Close it before deleting the profile.")));
            }
            g.identities.remove(pos);
            g.extras.remove(id);
        }
        let _ = self.secrets.delete(&secret_key(id));
        self.save();
        Ok(())
    }

    fn handoff_clicked(&self, session_id: &str) {
        let active = self.inner.lock().unwrap().active.as_ref().map(|a| a.session_id == session_id).unwrap_or(false);
        if active {
            self.set_shown(session_id, true);
        }
    }

    fn handoff_done(&self) {
        let (ended, next) = {
            let mut g = self.inner.lock().unwrap();
            let Some(ended) = g.active.take() else { return };
            g.active = g.queue.pop_front();
            (ended, g.active.clone())
        };
        self.set_shown(&ended.session_id, false);
        self.emit_updated(&ended.session_id);
        self.emit(CoreEvent::HandoffEnded { session_id: ended.session_id, result: Some(HandoffResult::Resolved), error: None });
        if let Some(n) = next {
            self.notifier.notify(n.clone());
            self.emit(CoreEvent::HandoffStarted { notice: n });
        }
    }

    fn active_handoff(&self) -> Option<HandoffNotice> {
        self.inner.lock().unwrap().active.clone()
    }

    fn queued_handoffs(&self) -> usize {
        self.inner.lock().unwrap().queue.len()
    }

    fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events.subscribe()
    }

    fn mcp_url(&self) -> String {
        self.mcp_url.clone()
    }

    fn mcp_listening(&self) -> bool {
        false
    }

    async fn open_identity_for_person(&self, id: &str) -> Result<SessionInfo, CoreError> {
        if !self.inner.lock().unwrap().identities.iter().any(|i| i.id == id) {
            return Err(CoreError::with_code("unknown_identity", "That profile no longer exists."));
        }
        if let Some(s) = self.running(id) {
            self.set_shown(&s.id, true);
            return Ok(self.running(id).unwrap_or(s));
        }
        self.check_proxy_reachable(id)?;
        Ok(self.launch(id, OpenedBy::Person, true))
    }

    async fn show_window(&self, session_id: &str) -> Result<(), CoreError> {
        let other = self.inner.lock().unwrap().active.as_ref().filter(|a| a.session_id != session_id).map(|a| a.session_id.clone());
        if let Some(other) = other {
            let name = self.sessions().into_iter().find(|s| s.id == other).map(|s| s.identity_name).unwrap_or_else(|| "Another browser".into());
            return Err(CoreError::with_code("window_busy", format!("{name} needs you first. Finish there and hand it back, then open this window.")));
        }
        if self.set_shown(session_id, true) {
            Ok(())
        } else {
            Err(CoreError::with_code("unknown_session", "That browser is no longer open."))
        }
    }

    async fn tuck_away(&self, session_id: &str) -> Result<(), CoreError> {
        if self.set_shown(session_id, false) {
            Ok(())
        } else {
            Err(CoreError::with_code("unknown_session", "That browser is no longer open."))
        }
    }

    async fn thumbnail(&self, session_id: &str, _max_width: u32) -> Result<Vec<u8>, CoreError> {
        let url = {
            let g = self.inner.lock().unwrap();
            let s = g.sessions.iter().find(|s| s.id == session_id).ok_or_else(|| CoreError::with_code("unknown_session", "That browser is no longer open."))?;
            s.url.clone().unwrap_or_default()
        };
        page_for(&url).map(|p| p.jpeg.to_vec()).ok_or_else(|| CoreError::with_code("blank_page", "The browser shows a blank page."))
    }

    async fn live_view(&self, session_id: &str, _max_width: u32) -> Result<Box<dyn LiveFrames>, CoreError> {
        let events = self.events.subscribe();
        let url = {
            let g = self.inner.lock().unwrap();
            let s = g.sessions.iter().find(|s| s.id == session_id).ok_or_else(|| CoreError::with_code("unknown_session", "That browser is no longer open."))?;
            s.url.clone()
        };
        Ok(Box::new(FakeLiveView { session_id: session_id.to_string(), events, first: Some(url), last: None }))
    }

    async fn identity_detail(&self, id: &str) -> Result<IdentityDetail, CoreError> {
        let (info, extra) = {
            let g = self.inner.lock().unwrap();
            let info = g.identities.iter().find(|i| i.id == id).cloned().ok_or_else(|| CoreError::with_code("unknown_identity", "That profile no longer exists."))?;
            (info, g.extras.get(id).cloned().unwrap_or_default())
        };
        let running = self.running(id).is_some();
        let h = hash(id);
        let fresh = extra.cleared_at.is_some_and(|c| c >= info.last_used_at.unwrap_or(0));
        let sites: Vec<SiteInfo> = if !running || fresh {
            vec![]
        } else {
            let n = 3 + (h % 3) as usize;
            (0..n)
                .map(|k| {
                    let (site, cookies) = SITES[(h as usize + k * 3) % SITES.len()];
                    SiteInfo { site: site.into(), cookie_count: cookies + (h >> k) % 7, last_seen: Some(now() - (k as i64 + 1) * 3_600_000 * (1 + (h as i64 >> k) % 20)) }
                })
                .collect()
        };
        let proxy = match extra.proxy.clone() {
            Some(p) => {
                let saved = if p.username.is_some() { self.secrets.get(&secret_key(id)).map(|v| v.is_some()) } else { Ok(false) };
                Some(ProxyView {
                    scheme: p.scheme,
                    host: p.host,
                    port: p.port,
                    username: p.username,
                    has_password: matches!(saved, Ok(true)),
                    password_unreadable: saved.is_err(),
                })
            }
            None => None,
        };
        let disk_bytes = if fresh { 6_400_000 } else { 96_000_000 + (h as u64 % 400) * 1_000_000 };
        Ok(IdentityDetail {
            info,
            persona: persona_for(extra.proxy.as_ref(), extra.device),
            proxy,
            start_url: extra.start_url,
            disk_bytes,
            signed_in_sites: sites,
            sites_known: running,
        })
    }

    fn proxy_password(&self, id: &str) -> Result<Option<String>, CoreError> {
        self.secrets.get(&secret_key(id))
    }

    fn set_proxy(&self, id: &str, proxy: Option<ProxyConfig>) -> Result<(), CoreError> {
        let proxy = proxy.map(check_proxy).transpose()?;
        {
            let g = self.inner.lock().unwrap();
            if !g.identities.iter().any(|i| i.id == id) {
                return Err(CoreError::with_code("unknown_identity", "That profile no longer exists."));
            }
        }
        match proxy.as_ref().and_then(|p| p.password.as_deref()).filter(|p| !p.is_empty()) {
            Some(pw) => self.secrets.set(&secret_key(id), pw)?,
            None => self.secrets.delete(&secret_key(id))?,
        }
        let stored = proxy.map(|p| ProxyConfig { password: None, ..p });
        self.inner.lock().unwrap().extras.entry(id.to_string()).or_default().proxy = stored;
        self.save();
        Ok(())
    }

    /// Stand-in answers by host: "*.invalid" cannot be reached, "slow." times out, password
    /// "wrong" (or no user name on an "auth." host) is refused; anything else comes out in a
    /// city picked from the host.
    async fn test_proxy(&self, proxy: ProxyConfig) -> Result<ProxyTestResult, CoreError> {
        let p = check_proxy(proxy)?;
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let failed = |reason, message: &str| Ok(ProxyTestResult::Failed { reason, message: message.into() });
        if p.host.ends_with(".invalid") {
            return failed(
                ProxyFailure::CannotConnect,
                &format!("Burrowser couldn't connect through the proxy at {}:{}. Check the host and port, and that the proxy is running.", p.host, p.port),
            );
        }
        if p.host.starts_with("slow.") {
            return failed(ProxyFailure::Timeout, "The proxy didn't answer in time. Check that it is running, then test again.");
        }
        if p.password.as_deref() == Some("wrong") {
            return failed(ProxyFailure::AuthFailed, "The proxy didn't accept the user name or password. Check them, then test again.");
        }
        if p.username.is_none() && p.host.starts_with("auth.") {
            return failed(ProxyFailure::AuthFailed, "The proxy asks for a user name and password. Enter them, then test again.");
        }
        Ok(ProxyTestResult::Ok { exit: stand_in_exit(&p.host), latency_ms: 80 + (hash(&p.host) as u64 % 300) })
    }

    fn set_start_url(&self, id: &str, url: Option<String>) -> Result<(), CoreError> {
        let url = check_start_url(url)?;
        {
            let mut g = self.inner.lock().unwrap();
            if !g.identities.iter().any(|i| i.id == id) {
                return Err(CoreError::with_code("unknown_identity", "That profile no longer exists."));
            }
            g.extras.entry(id.to_string()).or_default().start_url = url;
        }
        self.save();
        Ok(())
    }

    async fn clear_browsing_data(&self, id: &str) -> Result<(), CoreError> {
        if self.running(id).is_some() {
            return Err(CoreError::with_code("identity_in_use", "Close this browser before clearing its data."));
        }
        {
            let mut g = self.inner.lock().unwrap();
            if !g.identities.iter().any(|i| i.id == id) {
                return Err(CoreError::with_code("unknown_identity", "That profile no longer exists."));
            }
            g.extras.entry(id.to_string()).or_default().cleared_at = Some(now());
        }
        self.save();
        Ok(())
    }

    fn kernel_status(&self) -> KernelStatus {
        host_kernel_status()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Rec(Mutex<Vec<HandoffNotice>>);
    impl Notifier for Rec {
        fn notify(&self, n: HandoffNotice) {
            self.0.lock().unwrap().push(n);
        }
    }

    fn notice(s: &str) -> HandoffNotice {
        HandoffNotice { session_id: s.into(), identity: String::new(), identity_name: String::new(), kind: HandoffKind::Login, host: "linkedin.com".into(), note: None }
    }

    fn core() -> (FakeCore, Arc<Rec>) {
        let rec = Arc::new(Rec::default());
        (FakeCore::new(None, 47800, rec.clone()), rec)
    }

    #[test]
    fn identities_create_rename_delete() {
        let (c, _) = core();
        let w = c.create("Work".into()).unwrap();
        assert_eq!(c.create(" work ".into()).unwrap_err().message, "You already have a profile called Work.");
        assert_eq!(c.create("  ".into()).unwrap_err().message, "Give the profile a name.");
        c.rename_identity(&w.id, "Day job").unwrap();
        assert_eq!(c.identities().unwrap()[0].name, "Day job");
        c.delete_identity(&w.id).unwrap();
        assert!(c.identities().unwrap().is_empty());
        assert!(c.delete_identity("nope").is_err());
    }

    #[tokio::test]
    async fn import_reports_each_file() {
        use std::io::Write;
        let (c, _) = core();
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("work.fpprofile");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&good).unwrap());
        z.start_file("manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(br#"{"format":"fp-launcher-profile","version":1,"profile":{"name":"Imported","persona":{"seed":"abc"}}}"#).unwrap();
        z.finish().unwrap();
        let bad = dir.path().join("notes.txt");
        std::fs::write(&bad, "hello").unwrap();
        let paths = vec![bad.to_string_lossy().into_owned(), good.to_string_lossy().into_owned()];
        let (done, failed) = crate::commands::import_files(&c, &paths).await;
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].name, "Imported");
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].file, "notes.txt");
        assert!(!failed[0].message.is_empty());
        assert_eq!(c.identities().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn creating_with_settings_is_all_or_nothing() {
        let (c, _) = core();
        let proxy = ProxyConfig { scheme: ProxyScheme::Socks5, host: " p.example ".into(), port: 1080, username: Some("me".into()), password: Some("pw".into()) };
        let init = ProfileInit { proxy: Some(proxy.clone()), start_url: Some("https://example.com".into()), groups: vec!["Jobs".into(), "jobs".into()], ..ProfileInit::from("Work") };
        let w = c.create(init.clone()).unwrap();
        assert_eq!(w.groups, vec!["Jobs".to_string()]);
        let d = c.identity_detail(&w.id).await.unwrap();
        let p = d.proxy.unwrap();
        assert_eq!((p.host.as_str(), p.username.as_deref(), p.has_password), ("p.example", Some("me"), true));
        assert_eq!(d.start_url.as_deref(), Some("https://example.com"));
        assert_eq!(c.proxy_password(&w.id).unwrap().as_deref(), Some("pw"));

        for bad in [
            ProfileInit { start_url: Some("ftp://x".into()), ..ProfileInit::from("Shop") },
            ProfileInit { proxy: Some(ProxyConfig { port: 0, ..proxy.clone() }), ..ProfileInit::from("Shop") },
            ProfileInit { proxy: Some(ProxyConfig { username: None, ..proxy.clone() }), ..ProfileInit::from("Shop") },
            ProfileInit { groups: vec!["x".repeat(41)], ..ProfileInit::from("Shop") },
        ] {
            assert!(c.create(bad).is_err());
        }
        assert_eq!(c.identities().unwrap().len(), 1, "a refused profile was created");
    }

    #[tokio::test]
    async fn devices_and_a_new_fingerprint() {
        let (c, _) = core();
        assert_eq!(c.device_choices().contains(&Device::Mac), cfg!(target_os = "macos"));
        let mac = c.create_identity(ProfileInit { device: Device::Mac, ..ProfileInit::from("Mac") }).await;
        assert_eq!(mac.is_ok(), cfg!(target_os = "macos"));
        let home = c.create_identity("Home".into()).await.unwrap();
        let d = c.identity_detail(&home.id).await.unwrap().persona;
        assert_eq!((d.device.as_str(), d.gpu.as_deref(), d.device_note.as_deref()), ("Same as this computer", None, None));
        let win = c.create_identity(ProfileInit { device: Device::Windows, ..ProfileInit::from("Win") }).await.unwrap();
        let d = c.identity_detail(&win.id).await.unwrap().persona;
        assert_eq!((d.os.as_str(), d.device.as_str(), d.ua_major), ("Windows", "Windows PC", Some(158)));
        assert_eq!((d.device_id, d.device_origin), (Device::Windows, Some(DeviceOrigin::Generated)));
        assert!(d.gpu.is_some());
        assert_eq!(d.device_note.is_some(), !cfg!(windows));
        let phone = c.create_identity(ProfileInit { device: Device::Android, ..ProfileInit::from("Phone") }).await.unwrap();
        assert_eq!(c.identity_detail(&phone.id).await.unwrap().persona.os, "Android");

        c.new_fingerprint(&win.id).await.unwrap();
        c.open_identity_for_person(&win.id).await.unwrap();
        assert_eq!(c.new_fingerprint(&win.id).await.unwrap_err().code, "identity_in_use");
        assert_eq!(c.new_fingerprint("nope").await.unwrap_err().code, "unknown_identity");
    }

    #[test]
    fn groups_are_kept_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("ids.json");
        let c = FakeCore::new(Some(f.clone()), 1, Arc::new(Rec::default()));
        let w = c.create("Work".into()).unwrap();
        assert!(w.groups.is_empty());
        assert_eq!(c.set_groups(&w.id, &[" Jobs ".into(), "jobs".into(), "".into()]).unwrap().groups, ["Jobs"]);
        assert_eq!(c.set_groups(&w.id, &["a\nb".into()]).unwrap_err().code, "invalid_input");
        assert_eq!(c.set_groups("nope", &[]).unwrap_err().code, "unknown_identity");
        assert_eq!(FakeCore::new(Some(f.clone()), 1, Arc::new(Rec::default())).identities().unwrap()[0].groups, ["Jobs"]);
        // files written before groups existed
        std::fs::write(&f, r#"{"identities":[{"id":"x","name":"Old","createdAt":1,"lastUsedAt":null}]}"#).unwrap();
        assert!(FakeCore::new(Some(f), 1, Arc::new(Rec::default())).identities().unwrap()[0].groups.is_empty());
    }

    #[test]
    fn identities_persist_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("ids.json");
        let rec = Arc::new(Rec::default());
        FakeCore::new(Some(f.clone()), 1, rec.clone()).create("Shop".into()).unwrap();
        assert_eq!(FakeCore::new(Some(f), 1, rec).identities().unwrap()[0].name, "Shop");
    }

    #[tokio::test]
    async fn opening_an_identity_creates_it_and_marks_it_used() {
        let (c, _) = core();
        let mut rx = c.subscribe();
        let s = c.open_identity("Work").await.unwrap();
        assert!(!s.shown);
        assert_eq!(c.sessions().len(), 1);
        assert!(c.identities().unwrap()[0].last_used_at.is_some());
        assert!(matches!(rx.recv().await.unwrap(), CoreEvent::SessionOpened { .. }));
        // the same identity again reuses the open session
        assert_eq!(c.open_identity("work").await.unwrap().id, s.id);
        c.close_identity(&s.id).await.unwrap();
        assert!(c.sessions().is_empty());
    }

    #[tokio::test]
    async fn handoffs_run_one_at_a_time() {
        let (c, rec) = core();
        let a = c.open_identity("Work").await.unwrap();
        let b = c.open_identity("Shop").await.unwrap();
        c.simulate_handoff(notice(&a.id));
        c.simulate_handoff(notice(&b.id));
        assert_eq!(rec.0.lock().unwrap().len(), 1);
        assert_eq!(c.active_handoff().unwrap().session_id, a.id);
        assert_eq!(c.queued_handoffs(), 1);

        c.handoff_clicked(&b.id); // not active: ignored
        assert!(!c.sessions().iter().find(|s| s.id == b.id).unwrap().shown);
        c.handoff_clicked(&a.id);
        assert!(c.sessions().iter().find(|s| s.id == a.id).unwrap().shown);

        let mut rx = c.subscribe();
        c.handoff_done();
        let mut ended = false;
        while let Ok(e) = rx.try_recv() {
            if let CoreEvent::HandoffEnded { session_id, result, error } = e {
                assert_eq!(session_id, a.id);
                assert_eq!(result, Some(HandoffResult::Resolved));
                assert_eq!(error, None);
                ended = true;
            }
        }
        assert!(ended);
        assert!(!c.sessions().iter().find(|s| s.id == a.id).unwrap().shown);
        assert_eq!(c.active_handoff().unwrap().session_id, b.id);
        assert_eq!(rec.0.lock().unwrap().len(), 2);
        c.handoff_done();
        assert!(c.active_handoff().is_none());
        c.handoff_done(); // no-op
    }

    #[tokio::test]
    async fn a_person_opens_shows_and_tucks_away_a_browser() {
        let (c, _) = core();
        let w = c.create("Work".into()).unwrap();
        let mut rx = c.subscribe();
        let s = c.open_identity_for_person(&w.id).await.unwrap();
        assert!(s.shown);
        assert_eq!(s.opened_by, OpenedBy::Person);
        assert_eq!(s.identity, w.id);
        assert_eq!(s.identity_name, "Work");
        assert!(s.url.as_deref().unwrap().starts_with("https://"));
        assert!(matches!(rx.recv().await.unwrap(), CoreEvent::SessionOpened { .. }));
        // opening again reuses the browser
        assert_eq!(c.open_identity_for_person(&w.id).await.unwrap().id, s.id);
        c.tuck_away(&s.id).await.unwrap();
        assert!(!c.sessions()[0].shown);
        c.show_window(&s.id).await.unwrap();
        assert!(c.sessions()[0].shown);
        assert_eq!(c.tuck_away("nope").await.unwrap_err().code, "unknown_session");
        assert!(c.thumbnail(&s.id, 480).await.unwrap().starts_with(&[0xff, 0xd8]));
        assert_eq!(c.open_identity_for_person("nope").await.unwrap_err().code, "unknown_identity");
    }

    #[tokio::test]
    async fn sessions_report_needs_you_and_page_changes() {
        let (c, _) = core();
        let a = c.open_identity("Shop").await.unwrap();
        assert_eq!(a.opened_by, OpenedBy::Agent { name: None });
        assert_eq!(c.thumbnail(&a.id, 480).await.unwrap_err().code, "blank_page");
        let mut rx = c.subscribe();
        c.simulate_navigate(&a.id, "https://fernway.example/checkout");
        match rx.try_recv().unwrap() {
            CoreEvent::SessionUpdated { session } => assert_eq!(session.title.as_deref(), Some("Checkout - Fernway Outfitters")),
            e => panic!("{e:?}"),
        }
        let b = c.open_identity("Home").await.unwrap();
        c.simulate_handoff(notice(&a.id));
        assert!(c.sessions()[0].needs_you);
        // another window cannot come forward while a handoff holds the screen
        assert_eq!(c.show_window(&b.id).await.unwrap_err().code, "window_busy");
        c.show_window(&a.id).await.unwrap();
        c.handoff_done();
        assert!(!c.sessions()[0].needs_you);
    }

    #[tokio::test]
    async fn the_stand_in_proxy_test_answers_by_host() {
        let (c, _) = core();
        let px = |host: &str, user: Option<&str>, pw: Option<&str>| ProxyConfig {
            scheme: ProxyScheme::Http,
            host: host.into(),
            port: 8080,
            username: user.map(Into::into),
            password: pw.map(Into::into),
        };
        let reason = |r: ProxyTestResult| match r {
            ProxyTestResult::Failed { reason, message } => {
                assert!(!message.contains("wrong"));
                Some(reason)
            }
            ProxyTestResult::Ok { .. } => None,
        };
        assert!(matches!(c.test_proxy(px("p.example", Some("me"), Some("pw"))).await.unwrap(), ProxyTestResult::Ok { .. }));
        assert_eq!(reason(c.test_proxy(px("p.invalid", None, None)).await.unwrap()), Some(ProxyFailure::CannotConnect));
        assert_eq!(reason(c.test_proxy(px("slow.example", None, None)).await.unwrap()), Some(ProxyFailure::Timeout));
        assert_eq!(reason(c.test_proxy(px("p.example", Some("me"), Some("wrong"))).await.unwrap()), Some(ProxyFailure::AuthFailed));
        assert_eq!(reason(c.test_proxy(px("auth.example", None, None)).await.unwrap()), Some(ProxyFailure::AuthFailed));
        assert_eq!(c.test_proxy(px("http://x", None, None)).await.unwrap_err().code, "invalid_proxy");
    }

    #[tokio::test]
    async fn time_zone_follows_the_stand_in_proxy_and_an_unreachable_one_is_not_opened() {
        let (c, _) = core();
        let w = c.create("Work".into()).unwrap();
        let p = c.identity_detail(&w.id).await.unwrap().persona;
        assert_eq!((p.geo_source, p.geo_place), (GeoSource::Computer, None));
        let px = |host: &str| ProxyConfig { scheme: ProxyScheme::Http, host: host.into(), port: 8080, username: None, password: None };
        c.set_proxy(&w.id, Some(px("p.example"))).unwrap();
        let p = c.identity_detail(&w.id).await.unwrap().persona;
        let exit = stand_in_exit("p.example");
        assert_eq!(p.geo_source, GeoSource::Proxy);
        assert_eq!(p.geo_place, Some(format!("{}, {}", exit.city, exit.country)));
        assert_eq!(p.timezone.as_deref(), Some(exit.timezone.as_str()));

        c.set_proxy(&w.id, Some(px("down.example"))).unwrap();
        for e in [c.open_identity_for_person(&w.id).await.unwrap_err(), c.open_identity("Work").await.unwrap_err()] {
            assert_eq!(e.code, "proxy_unreachable");
            assert!(e.message.starts_with("Couldn't reach the proxy for Work"), "{}", e.message);
        }
        assert!(c.sessions().is_empty());
    }

    #[tokio::test]
    async fn identity_detail_proxy_start_page_and_clearing() {
        let (c, _) = core();
        let w = c.create("Work".into()).unwrap();
        let d = c.identity_detail(&w.id).await.unwrap();
        assert!(!d.sites_known && d.signed_in_sites.is_empty());
        assert!(d.persona.hardware_concurrency > 0);

        let socks = ProxyConfig { scheme: ProxyScheme::Socks5, host: "proxy.example.com".into(), port: 1080, username: Some("me".into()), password: Some("pw".into()) };
        c.set_proxy(&w.id, Some(socks)).unwrap();
        let p = c.identity_detail(&w.id).await.unwrap().proxy.unwrap();
        assert_eq!((p.username.as_deref(), p.has_password), (Some("me"), true));
        assert_eq!(c.proxy_password(&w.id).unwrap().as_deref(), Some("pw"));
        let only_pw = ProxyConfig { scheme: ProxyScheme::Http, host: "proxy.example.com".into(), port: 1080, username: None, password: Some("pw".into()) };
        assert_eq!(c.set_proxy(&w.id, Some(only_pw)).unwrap_err().code, "invalid_input");
        let proxy = ProxyConfig { scheme: ProxyScheme::Http, host: " proxy.example.com ".into(), port: 1080, username: None, password: None };
        c.set_proxy(&w.id, Some(proxy)).unwrap();
        let p = c.identity_detail(&w.id).await.unwrap().proxy.unwrap();
        assert_eq!((p.host.as_str(), p.port, p.has_password), ("proxy.example.com", 1080, false));
        assert!(c.proxy_password(&w.id).unwrap().is_none(), "a proxy without a password drops the saved one");
        let bad = ProxyConfig { scheme: ProxyScheme::Http, host: "http://x".into(), port: 80, username: None, password: None };
        assert_eq!(c.set_proxy(&w.id, Some(bad)).unwrap_err().code, "invalid_proxy");
        c.set_proxy(&w.id, None).unwrap();
        assert!(c.identity_detail(&w.id).await.unwrap().proxy.is_none());
        assert!(c.proxy_password(&w.id).unwrap().is_none());

        assert_eq!(c.set_start_url(&w.id, Some("javascript:alert(1)".into())).unwrap_err().code, "invalid_url");
        c.set_start_url(&w.id, Some("https://notebook.example/team/quarterly-planning".into())).unwrap();
        let s = c.open_identity_for_person(&w.id).await.unwrap();
        assert_eq!(s.title.as_deref(), Some("Quarterly planning - Notebook"));
        let d = c.identity_detail(&w.id).await.unwrap();
        assert!(d.sites_known && !d.signed_in_sites.is_empty());

        assert_eq!(c.clear_browsing_data(&w.id).await.unwrap_err().code, "identity_in_use");
        assert_eq!(c.delete_identity(&w.id).unwrap_err().code, "identity_in_use");
        c.close_identity(&s.id).await.unwrap();
        let before = c.identity_detail(&w.id).await.unwrap().disk_bytes;
        c.clear_browsing_data(&w.id).await.unwrap();
        assert!(c.identity_detail(&w.id).await.unwrap().disk_bytes < before);
    }

    #[test]
    fn a_proxy_password_is_kept_out_of_the_identities_file() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("ids.json");
        let c = FakeCore::new(Some(f.clone()), 1, Arc::new(Rec::default()));
        let w = c.create("Work".into()).unwrap();
        let proxy = ProxyConfig { scheme: ProxyScheme::Http, host: "p.example".into(), port: 8080, username: Some("me".into()), password: Some("hunter2-secret".into()) };
        c.set_proxy(&w.id, Some(proxy)).unwrap();
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.contains("p.example") && text.contains("\"me\"") && !text.contains("hunter2"));
        // older files held only the identity list
        std::fs::write(&f, serde_json::to_string(&vec![w.clone()]).unwrap()).unwrap();
        assert_eq!(FakeCore::new(Some(f), 1, Arc::new(Rec::default())).identities().unwrap()[0].id, w.id);
    }

    #[test]
    fn kernel_status_reports_a_missing_kernel() {
        std::env::set_var("BURROWSER_KERNEL", "/nonexistent/burrowser-kernel");
        let k = host_kernel_status();
        std::env::remove_var("BURROWSER_KERNEL");
        assert!(!k.found);
        assert_eq!(k.path.as_deref(), Some("/nonexistent/burrowser-kernel"));
        assert_eq!(k.version, None);
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;

    #[derive(Default)]
    struct Rec(Mutex<Vec<HandoffNotice>>);
    impl Notifier for Rec {
        fn notify(&self, n: HandoffNotice) {
            self.0.lock().unwrap().push(n);
        }
    }

    fn notice(s: &str) -> HandoffNotice {
        HandoffNotice { session_id: s.into(), identity: String::new(), identity_name: String::new(), kind: HandoffKind::Captcha, host: "x.example".into(), note: None }
    }

    #[tokio::test]
    async fn closing_a_browser_drops_its_handoffs_and_starts_the_next() {
        let rec = Arc::new(Rec::default());
        let c = FakeCore::new(None, 1, rec.clone());
        let a = c.open_identity("A").await.unwrap();
        let b = c.open_identity("B").await.unwrap();
        let d = c.open_identity("D").await.unwrap();
        c.simulate_handoff(notice(&a.id));
        c.simulate_handoff(notice(&b.id));
        c.simulate_handoff(notice(&d.id));
        // a queued one goes quietly
        c.close_identity(&b.id).await.unwrap();
        assert_eq!(c.queued_handoffs(), 1);
        assert_eq!(c.active_handoff().unwrap().session_id, a.id);
        // the active one ends as Closed and the next starts
        let mut rx = c.subscribe();
        c.close_identity(&a.id).await.unwrap();
        assert_eq!(c.active_handoff().unwrap().session_id, d.id);
        assert_eq!(c.queued_handoffs(), 0);
        assert_eq!(rec.0.lock().unwrap().last().unwrap().session_id, d.id);
        let mut seen = vec![];
        while let Ok(e) = rx.try_recv() {
            seen.push(e);
        }
        assert!(seen.iter().any(|e| matches!(e, CoreEvent::HandoffEnded { result: Some(HandoffResult::Closed), .. })));
        assert!(seen.iter().any(|e| matches!(e, CoreEvent::HandoffStarted { notice } if notice.session_id == d.id)));
    }

    #[tokio::test]
    async fn agents_skip_the_start_page() {
        let c = FakeCore::new(None, 1, Arc::new(Rec::default()));
        let w = c.create("Work".into()).unwrap();
        c.set_start_url(&w.id, Some("https://notebook.example/team/quarterly-planning".into())).unwrap();
        let s = c.open_identity("Work").await.unwrap();
        assert_eq!(s.url.as_deref(), Some("about:blank"));
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    struct Quiet;
    impl Notifier for Quiet {
        fn notify(&self, _: HandoffNotice) {}
    }

    #[tokio::test]
    async fn the_preview_live_view_follows_navigations_and_ends_with_the_browser() {
        let c = FakeCore::new(None, 1, Arc::new(Quiet));
        let s = c.open_identity("Work").await.unwrap();
        let mut v = c.live_view(&s.id, 640).await.unwrap();
        c.simulate_navigate(&s.id, PAGES[0].url);
        let f = v.next().await.unwrap();
        use base64::Engine;
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(&f.jpeg_base64).unwrap(), PAGES[0].jpeg);
        // the same page again gives no new frame; another page does
        c.simulate_navigate(&s.id, PAGES[0].url);
        c.simulate_navigate(&s.id, PAGES[1].url);
        let f = v.next().await.unwrap();
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(&f.jpeg_base64).unwrap(), PAGES[1].jpeg);
        c.note_run(&s.id, "k1");
        c.note_run(&s.id, "k1");
        assert_eq!(c.sessions()[0].runs, vec!["k1".to_string()]);
        c.close_identity(&s.id).await.unwrap();
        assert!(v.next().await.is_none());
        assert_eq!(c.live_view(&s.id, 640).await.err().unwrap().code, "unknown_session");
    }
}

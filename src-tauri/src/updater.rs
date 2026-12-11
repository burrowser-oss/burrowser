//! App self-update. The update signature public key is baked in at compile time from
//! `BURROWSER_UPDATER_PUBKEY`; a build without it has no updater (dev and unofficial builds).
//!
//! [`AppUpdater`] is the state machine Settings, the tray and the quit path share. It checks the
//! update manifest (through an [`UpdateSource`], the Tauri updater plugin in the app) and the
//! website's version gate (through a [`SiteCheck`]), downloads in the background, and installs
//! only when the person clicks "Restart to update" or quits. It never restarts on its own.
//! The Tauri wiring lives in `app_update.rs`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tauri::utils::config::BundleType;

/// A failure worth seeing: to the log and to stderr like the shell's other `[burrowser]` lines
/// (the app installs no logger). Never pass keys or URLs with credentials.
macro_rules! warn_out {
    ($($t:tt)*) => {{
        let m = format!($($t)*);
        log::warn!("{m}");
        eprintln!("[burrowser] {m}");
    }};
}
pub(crate) use warn_out;

/// Build-time environment variable holding the Tauri updater public key (the base64 text that
/// `tauri signer generate` writes to the `.pub` file).
pub const UPDATER_PUBKEY_ENV: &str = "BURROWSER_UPDATER_PUBKEY";

/// The updater public key this binary was built with, or `None` when the updater is disabled.
pub fn updater_pubkey() -> Option<&'static str> {
    pubkey_from(option_env!("BURROWSER_UPDATER_PUBKEY"))
}

/// A missing or blank value means "no updater"; surrounding whitespace is ignored.
fn pubkey_from(raw: Option<&'static str>) -> Option<&'static str> {
    raw.map(str::trim).filter(|k| !k.is_empty())
}

/// Where the account server serves the Tauri updater manifest. The installers themselves are on
/// GitHub Releases; the manifest stays on the server so a release only goes out with a site deploy.
pub const APP_MANIFEST_PATH: &str = "/api/v1/app/latest.json";

/// The updater manifest on `server`, under the same rule as the account server itself: https,
/// or plain http only on this computer.
pub fn app_manifest_url(server: &str) -> Result<url::Url, String> {
    let base = crate::settings::normalize_server(server)?;
    url::Url::parse(&format!("{base}{APP_MANIFEST_PATH}")).map_err(|e| e.to_string())
}

/// The whole update state after every change. Payload: [`AppUpdateView`].
pub const EV_APP_UPDATE: &str = "bw://app-update";
/// The first check (manifest and website) this long after start.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
/// Then every 6 hours (failures retry sooner, like the engine timer).
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// At most this often a progress event goes out.
pub const PROGRESS_EVERY: Duration = crate::kernel_ui::PROGRESS_EVERY;
/// Where the person gets an installer by hand when the website does not say.
pub const FALLBACK_DOWNLOAD_PAGE: &str = "https://burrowser.com/download";

/// How this copy of Burrowser was installed decides whether it can replace itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum InstallKind {
    /// macOS .app, Windows NSIS, Linux AppImage: download, then install at restart or quit.
    #[serde(rename = "self")]
    SelfUpdate,
    /// Windows MSI, Linux deb or rpm, anything unknown: check only and link to the download page.
    #[serde(rename = "manual")]
    Manual,
}

/// What [`install_kind`] looks at, injectable for tests.
#[derive(Debug, Clone)]
pub struct InstallEnv {
    /// `std::env::consts::OS`
    pub os: &'static str,
    /// The bundle the binary was packed into (`tauri::utils::platform::bundle_type()`).
    pub bundle: Option<BundleType>,
    /// `APPIMAGE` is set (Linux, running from an AppImage).
    pub appimage: bool,
    /// The executable sits in `<name>.app/Contents/MacOS` (macOS reports `App` even for a bare
    /// development binary, and the updater would then extract over its folder).
    pub in_app_bundle: bool,
}

impl InstallEnv {
    pub fn current() -> Self {
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
        Self {
            os: std::env::consts::OS,
            bundle: tauri::utils::platform::bundle_type(),
            appimage: std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty()),
            in_app_bundle: exe.contains(".app/Contents/MacOS"),
        }
    }
}

/// Self-update only where the updater can install in place; everything else gets the page.
pub fn install_kind(env: &InstallEnv) -> InstallKind {
    let ok = match env.os {
        "macos" => env.bundle == Some(BundleType::App) && env.in_app_bundle,
        "windows" => env.bundle == Some(BundleType::Nsis),
        "linux" => env.appimage && env.bundle == Some(BundleType::AppImage),
        _ => false,
    };
    if ok {
        InstallKind::SelfUpdate
    } else {
        InstallKind::Manual
    }
}

/// The website's platform name (the Tauri updater target) for `/api/v1/app/version`.
pub fn site_platform(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("darwin-aarch64"),
        ("macos", "x86_64") => Some("darwin-x86_64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        ("linux", "x86_64") => Some("linux-x86_64"),
        _ => None,
    }
}

/// `GET /api/v1/app/version` on the website (extra fields such as `status` are ignored).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteAnswer {
    pub latest: String,
    pub min_supported: String,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

/// Whether `current` is older than `min`. Anything that does not parse never counts as older:
/// a broken answer must not nag.
pub fn version_below(current: &str, min: &str) -> bool {
    match (semver::Version::parse(current.trim()), semver::Version::parse(min.trim())) {
        (Ok(c), Ok(m)) => c < m,
        _ => false,
    }
}

/// The page to get an installer by hand: the website's link when it is https, else the default.
pub fn download_page(url: Option<&str>) -> String {
    url.and_then(|u| crate::settings::external_url(u).ok())
        .filter(|u| u.scheme() == "https" || cfg!(debug_assertions))
        .map(|u| u.to_string())
        .unwrap_or_else(|| FALLBACK_DOWNLOAD_PAGE.to_string())
}

/// This version is older than the oldest one the website still supports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Required {
    pub min_supported: String,
    pub latest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Status {
    /// This build has no updater (no signing key was built in).
    Off,
    /// Not checked yet.
    Idle,
    Checking,
    UpToDate,
    /// A newer version exists and is not being downloaded: automatic download is off, or this
    /// install can only be updated by hand.
    Available { version: String, notes: Option<String> },
    Downloading { version: String, received: u64, total: Option<u64> },
    /// Downloaded and verified; installs at "Restart to update" or quit.
    Ready { version: String },
    /// The last check or download failed; `version` when a download did.
    #[serde(rename_all = "camelCase")]
    Failed { error: String, version: Option<String> },
}

/// What Settings, the tray and the banner show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateView {
    pub current_version: String,
    pub status: Status,
    pub install_kind: InstallKind,
    /// "Update Burrowser automatically".
    pub auto_download: bool,
    /// Unix ms of the last check that reached the update server.
    pub last_checked_at: Option<i64>,
    /// The page for "Download the new version".
    pub download_url: String,
    /// Set while this version is below the website's minimum.
    pub required: Option<Required>,
}

/// A newer release the manifest announced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub version: String,
    pub notes: Option<String>,
}

/// Why a check or download failed; the detail only goes to the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    Network(String),
    /// The package or its signature did not verify.
    Damaged(String),
    Other(String),
}

impl SourceError {
    fn detail(&self) -> &str {
        match self {
            SourceError::Network(d) | SourceError::Damaged(d) | SourceError::Other(d) => d,
        }
    }
}

/// The update manifest and package (the Tauri updater plugin in the app).
#[async_trait]
pub trait UpdateSource: Send + Sync {
    async fn check(&self) -> Result<Option<Found>, SourceError>;
    /// Downloads and verifies the release the last check found and keeps it for `install`.
    /// `progress(received so far, total)`.
    async fn download(&self, progress: Box<dyn FnMut(u64, Option<u64>) + Send>) -> Result<(), SourceError>;
    /// Installs the kept package. `restart`: Burrowser starts again afterwards (Windows asks
    /// the installer; elsewhere Tauri relaunches).
    fn install(&self, restart: bool) -> Result<(), SourceError>;
}

/// The website's version gate.
#[async_trait]
pub trait SiteCheck: Send + Sync {
    async fn fetch(&self) -> Result<SiteAnswer, String>;
}

/// What the updater tells the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    Changed(AppUpdateView),
    /// A version finished downloading (once per version): tray item and one notification.
    Ready(String),
}

pub type Notify = Arc<dyn Fn(Signal) + Send + Sync>;

/// What a restart would interrupt right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Busy {
    pub browsers: usize,
    /// Conversations and task runs in progress.
    pub agents: usize,
    /// An agent waits for the person (a handoff or a sign-in).
    pub waiting: bool,
}

impl Busy {
    /// The question to ask before restarting, in `lang`; None when nothing would be interrupted.
    /// A waiting agent only counts without open browsers (closing them cancels the wait).
    pub fn confirm_text(&self, lang: &str) -> Option<String> {
        use crate::i18n::{tr_in, tr_n_in};
        let (b, a) = (self.browsers as i64, self.agents as i64);
        let waiting = self.waiting && b == 0;
        Some(match (b > 0, a > 0, waiting) {
            (false, false, false) => return None,
            (true, false, _) => tr_n_in(lang, "restartConfirm.browsers", b, &[]),
            (true, true, _) => {
                let browsers = tr_n_in(lang, "restartConfirm.part.browsers", b, &[]);
                let agents = tr_n_in(lang, "restartConfirm.part.agents", a, &[]);
                tr_in(lang, "restartConfirm.browsersAgents", &[("browsers", &browsers), ("agents", &agents)])
            }
            (false, true, false) => tr_n_in(lang, "restartConfirm.agents", a, &[]),
            (false, true, true) => tr_n_in(lang, "restartConfirm.agentsWaiting", a, &[]),
            (false, false, true) => tr_in(lang, "restartConfirm.waiting", &[]),
        })
    }
}

/// Why "Restart to update" did not go ahead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartRefused {
    NotReady,
    /// Something would be interrupted: ask first, with this text.
    Confirm(String),
}

/// Keys of the failure texts kept in `Status::Failed` (worded when the failure happens).
pub const CHECK_FAILED: &str = "err.update.checkFailed";
pub const DOWNLOAD_FAILED: &str = "err.update.downloadFailed";
pub const DOWNLOAD_DAMAGED: &str = "err.update.downloadDamaged";

struct Inner {
    status: Status,
    last_checked_at: Option<i64>,
    required: Option<Required>,
    download_url: String,
    /// "Restart to update" was accepted: install with a relaunch.
    restart: bool,
    /// The package was handed to the installer (at most once).
    installed: bool,
    last_sent: Option<Instant>,
    /// The version the Ready signal went out for.
    announced: Option<String>,
}

pub struct UpdaterOptions {
    pub current_version: String,
    pub kind: InstallKind,
    /// None: this build has no updater; nothing is ever checked.
    pub source: Option<Arc<dyn UpdateSource>>,
    pub site: Option<Arc<dyn SiteCheck>>,
    /// Reads the "Update Burrowser automatically" setting.
    pub auto_download: Arc<dyn Fn() -> bool + Send + Sync>,
    pub notify: Notify,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

pub struct AppUpdater {
    opts: UpdaterOptions,
    inner: Mutex<Inner>,
    /// One check or download at a time.
    run: tokio::sync::Mutex<()>,
}

impl AppUpdater {
    pub fn new(opts: UpdaterOptions) -> Arc<Self> {
        let status = if opts.source.is_some() { Status::Idle } else { Status::Off };
        Arc::new(Self {
            opts,
            inner: Mutex::new(Inner {
                status,
                last_checked_at: None,
                required: None,
                download_url: FALLBACK_DOWNLOAD_PAGE.into(),
                restart: false,
                installed: false,
                last_sent: None,
                announced: None,
            }),
            run: tokio::sync::Mutex::new(()),
        })
    }

    pub fn enabled(&self) -> bool {
        self.opts.source.is_some()
    }

    pub fn view(&self) -> AppUpdateView {
        let i = self.inner.lock().unwrap();
        self.view_of(&i)
    }

    fn view_of(&self, i: &Inner) -> AppUpdateView {
        AppUpdateView {
            current_version: self.opts.current_version.clone(),
            status: i.status.clone(),
            install_kind: self.opts.kind,
            auto_download: (self.opts.auto_download)(),
            last_checked_at: i.last_checked_at,
            download_url: i.download_url.clone(),
            required: i.required.clone(),
        }
    }

    /// The version waiting for a restart, if any.
    pub fn ready(&self) -> Option<String> {
        match &self.inner.lock().unwrap().status {
            Status::Ready { version } => Some(version.clone()),
            _ => None,
        }
    }

    /// Changes the state, then tells the shell (never with the lock held).
    fn set(&self, f: impl FnOnce(&mut Inner)) {
        let v = {
            let mut i = self.inner.lock().unwrap();
            f(&mut i);
            self.view_of(&i)
        };
        (self.opts.notify)(Signal::Changed(v));
    }

    /// Tells the shell again (a setting the view shows changed).
    pub fn changed(&self) {
        self.set(|_| {});
    }

    /// One check: the website gate, then the manifest; with automatic download on, a newer
    /// version is downloaded right away. Returns whether the update server answered (the timer
    /// retries sooner when it did not). A check that finds one already running returns at once.
    pub async fn check(self: &Arc<Self>) -> bool {
        let Some(source) = self.opts.source.clone() else { return true };
        let Ok(_run) = self.run.try_lock() else { return true };
        self.check_site().await;
        if self.ready().is_some() {
            return true;
        }
        self.set(|i| i.status = Status::Checking);
        match source.check().await {
            Err(e) => {
                warn_out!("app update check failed: {}", e.detail());
                self.set(|i| i.status = Status::Failed { error: crate::i18n::tr(CHECK_FAILED, &[]), version: None });
                false
            }
            Ok(None) => {
                let now = (self.opts.now_ms)();
                self.set(|i| {
                    i.status = Status::UpToDate;
                    i.last_checked_at = Some(now);
                });
                true
            }
            Ok(Some(found)) => {
                let now = (self.opts.now_ms)();
                log::info!("Burrowser {} is available", found.version);
                self.set(|i| {
                    i.status = Status::Available { version: found.version.clone(), notes: found.notes.clone() };
                    i.last_checked_at = Some(now);
                });
                if self.opts.kind == InstallKind::SelfUpdate && (self.opts.auto_download)() {
                    self.download_now(&source, found.version).await;
                }
                true
            }
        }
    }

    /// "Download update" (automatic download off) or "Try again" after a failed download.
    /// Checks first when nothing was found yet. Returns whether the download worked.
    pub async fn download(self: &Arc<Self>) -> bool {
        let Some(source) = self.opts.source.clone() else { return false };
        if self.opts.kind != InstallKind::SelfUpdate {
            return false;
        }
        let Ok(_run) = self.run.try_lock() else { return false };
        let version = match self.inner.lock().unwrap().status.clone() {
            Status::Available { version, .. } | Status::Failed { version: Some(version), .. } => version,
            _ => return false,
        };
        self.download_now(&source, version).await
    }

    async fn download_now(self: &Arc<Self>, source: &Arc<dyn UpdateSource>, version: String) -> bool {
        self.set(|i| {
            i.status = Status::Downloading { version: version.clone(), received: 0, total: None };
            i.last_sent = Some(Instant::now());
        });
        let me = self.clone();
        let progress = Box::new(move |received: u64, total: Option<u64>| me.progress(Instant::now(), received, total));
        match source.download(progress).await {
            Ok(()) => {
                log::info!("Burrowser {version} downloaded; it installs at restart or quit");
                let announce = {
                    let mut i = self.inner.lock().unwrap();
                    let fresh = i.announced.as_deref() != Some(version.as_str());
                    i.announced = Some(version.clone());
                    fresh
                };
                self.set(|i| i.status = Status::Ready { version: version.clone() });
                if announce {
                    (self.opts.notify)(Signal::Ready(version));
                }
                true
            }
            Err(e) => {
                warn_out!("app update download failed: {}", e.detail());
                let error = if matches!(e, SourceError::Damaged(_)) { DOWNLOAD_DAMAGED } else { DOWNLOAD_FAILED };
                self.set(|i| i.status = Status::Failed { error: crate::i18n::tr(error, &[]), version: Some(version.clone()) });
                false
            }
        }
    }

    /// Bytes arrived: an event at most every [`PROGRESS_EVERY`], and always for the last chunk.
    fn progress(&self, now: Instant, received: u64, total: Option<u64>) {
        let v = {
            let mut i = self.inner.lock().unwrap();
            let Status::Downloading { version, .. } = &i.status else { return };
            i.status = Status::Downloading { version: version.clone(), received, total };
            let finished = total.is_some_and(|t| received >= t);
            let due = i.last_sent.is_none_or(|t| now.duration_since(t) >= PROGRESS_EVERY);
            if !(due || finished) {
                return;
            }
            i.last_sent = Some(now);
            self.view_of(&i)
        };
        (self.opts.notify)(Signal::Changed(v));
    }

    /// Asks the website whether this version is still supported. Unreachable or odd answers
    /// change nothing: Burrowser keeps working.
    async fn check_site(&self) {
        let Some(site) = &self.opts.site else { return };
        match site.fetch().await {
            Ok(a) => {
                let below = version_below(&self.opts.current_version, &a.min_supported);
                if below {
                    // i18n-ignore: log line
                    warn_out!("Burrowser {} is below the minimum supported version {}", self.opts.current_version, a.min_supported);
                }
                self.set(|i| {
                    i.download_url = download_page(a.download_url.as_deref());
                    i.required = below.then(|| Required { min_supported: a.min_supported.clone(), latest: a.latest.clone() });
                });
            }
            Err(e) => warn_out!("could not ask the website for the supported versions: {e}"),
        }
    }

    /// "Restart to update". Never restarts by itself: the caller restarts after `Ok`. When
    /// browsers are open or agents work, the person has to confirm first.
    pub fn restart(&self, confirmed: bool, busy: &Busy, lang: &str) -> Result<(), RestartRefused> {
        if self.ready().is_none() {
            return Err(RestartRefused::NotReady);
        }
        if !confirmed {
            if let Some(text) = busy.confirm_text(lang) {
                return Err(RestartRefused::Confirm(text));
            }
        }
        self.inner.lock().unwrap().restart = true;
        Ok(())
    }

    /// Burrowser is quitting (or restarting for the update): install the downloaded version,
    /// at most once. Returns whether an install was attempted.
    pub fn install_on_exit(&self) -> bool {
        let Some(source) = &self.opts.source else { return false };
        let restart = {
            let mut i = self.inner.lock().unwrap();
            if !matches!(i.status, Status::Ready { .. }) || i.installed {
                return false;
            }
            i.installed = true;
            i.restart
        };
        match source.install(restart) {
            Ok(()) => log::info!("Burrowser update installed"),
            Err(e) => warn_out!("Burrowser update did not install: {}", e.detail()), // i18n-ignore: log line
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::UpdateTimer;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::SystemTime;

    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEFCQ0QKUldUVEVTVA==";

    #[test]
    fn updater_disabled_without_pubkey() {
        assert_eq!(pubkey_from(None), None);
        assert_eq!(pubkey_from(Some("")), None);
        assert_eq!(pubkey_from(Some("  \n")), None);
    }

    #[test]
    fn updater_pubkey_is_trimmed() {
        assert_eq!(pubkey_from(Some(KEY)), Some(KEY));
        assert_eq!(pubkey_from(Some(" dW50cnVzdGVk\n")), Some("dW50cnVzdGVk"));
    }

    #[test]
    fn app_manifest_is_on_the_account_server() {
        assert_eq!(app_manifest_url("https://burrowser.com").unwrap().as_str(), "https://burrowser.com/api/v1/app/latest.json");
        assert_eq!(app_manifest_url(" https://burrowser.com/ ").unwrap().as_str(), "https://burrowser.com/api/v1/app/latest.json");
        assert_eq!(app_manifest_url("http://127.0.0.1:8787").unwrap().as_str(), "http://127.0.0.1:8787/api/v1/app/latest.json");
        assert!(app_manifest_url("http://example.com").is_err());
        assert!(app_manifest_url("not a url").is_err());
    }

    #[test]
    fn updater_pubkey_matches_build_env() {
        let expected = option_env!("BURROWSER_UPDATER_PUBKEY").map(str::trim).filter(|k| !k.is_empty());
        assert_eq!(updater_pubkey(), expected);
        assert_eq!(UPDATER_PUBKEY_ENV, "BURROWSER_UPDATER_PUBKEY");
    }

    /// A scripted update server.
    #[derive(Default)]
    struct FakeSource {
        found: Mutex<Option<Found>>,
        check_fails: AtomicBool,
        download_fails: Mutex<Option<SourceError>>,
        checks: AtomicUsize,
        downloads: AtomicUsize,
        installs: Mutex<Vec<bool>>,
    }

    #[async_trait]
    impl UpdateSource for FakeSource {
        async fn check(&self) -> Result<Option<Found>, SourceError> {
            self.checks.fetch_add(1, Ordering::SeqCst);
            if self.check_fails.load(Ordering::SeqCst) {
                return Err(SourceError::Network("offline".into()));
            }
            Ok(self.found.lock().unwrap().clone())
        }
        async fn download(&self, mut progress: Box<dyn FnMut(u64, Option<u64>) + Send>) -> Result<(), SourceError> {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            for n in [100, 200, 300] {
                progress(n, Some(300));
            }
            match self.download_fails.lock().unwrap().clone() {
                Some(e) => Err(e),
                None => Ok(()),
            }
        }
        fn install(&self, restart: bool) -> Result<(), SourceError> {
            self.installs.lock().unwrap().push(restart);
            Ok(())
        }
    }

    struct FakeSite(Result<SiteAnswer, String>);

    #[async_trait]
    impl SiteCheck for FakeSite {
        async fn fetch(&self) -> Result<SiteAnswer, String> {
            self.0.clone()
        }
    }

    struct Rig {
        up: Arc<AppUpdater>,
        source: Arc<FakeSource>,
        signals: Arc<Mutex<Vec<Signal>>>,
        auto: Arc<AtomicBool>,
    }

    impl Rig {
        fn readies(&self) -> Vec<String> {
            self.signals.lock().unwrap().iter().filter_map(|s| if let Signal::Ready(v) = s { Some(v.clone()) } else { None }).collect()
        }
    }

    fn answer(min: &str) -> SiteAnswer {
        SiteAnswer { latest: "0.3.0".into(), min_supported: min.into(), download_url: Some("https://burrowser.com/mac".into()), notes: None }
    }

    fn rig(kind: InstallKind, site: Option<Result<SiteAnswer, String>>) -> Rig {
        let source = Arc::new(FakeSource::default());
        let signals = Arc::new(Mutex::new(vec![]));
        let auto = Arc::new(AtomicBool::new(true));
        let up = AppUpdater::new(UpdaterOptions {
            current_version: "0.2.0".into(),
            kind,
            source: Some(source.clone()),
            site: site.map(|s| Arc::new(FakeSite(s)) as Arc<dyn SiteCheck>),
            auto_download: { let a = auto.clone(); Arc::new(move || a.load(Ordering::SeqCst)) },
            notify: { let s = signals.clone(); Arc::new(move |sig| s.lock().unwrap().push(sig)) },
            now_ms: Arc::new(|| 1_000),
        });
        Rig { up, source, signals, auto }
    }

    fn found(v: &str) -> Option<Found> {
        Some(Found { version: v.into(), notes: Some("Faster sign-in".into()) })
    }

    #[test]
    fn checks_on_start_and_every_6h() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let mut t = UpdateTimer::with_schedule(t0, FIRST_CHECK_DELAY, CHECK_INTERVAL);
        assert!(!t.due(t0 + Duration::from_secs(29)));
        let first = t0 + FIRST_CHECK_DELAY;
        assert!(t.due(first), "checks shortly after start");
        t.record(first, true);
        assert!(!t.due(first + Duration::from_secs(6 * 3600 - 1)));
        assert!(t.due(first + Duration::from_secs(6 * 3600)), "then every 6 hours");
        // offline: tries again in 5 minutes, not 6 hours
        let next = first + CHECK_INTERVAL;
        t.record(next, false);
        assert!(t.due(next + Duration::from_secs(5 * 60)));
        assert_eq!(CHECK_INTERVAL, Duration::from_secs(6 * 3600));
    }

    #[tokio::test]
    async fn downloads_in_background_then_offers_restart() {
        let r = rig(InstallKind::SelfUpdate, None);
        *r.source.found.lock().unwrap() = found("0.3.0");
        assert!(r.up.check().await);
        assert_eq!(r.up.view().status, Status::Ready { version: "0.3.0".into() });
        assert_eq!(r.up.ready().as_deref(), Some("0.3.0"));
        assert_eq!(r.up.view().last_checked_at, Some(1_000));
        // progress went out, the last chunk always
        let progress: Vec<_> = r.signals.lock().unwrap().iter().filter_map(|s| match s {
            Signal::Changed(AppUpdateView { status: Status::Downloading { received, total, .. }, .. }) => Some((*received, *total)),
            _ => None,
        }).collect();
        assert_eq!(progress.first(), Some(&(0, None)));
        assert_eq!(progress.last(), Some(&(300, Some(300))));
        // one notification (and tray item) per version, even after more checks
        assert_eq!(r.readies(), vec!["0.3.0".to_string()]);
        assert!(r.up.check().await);
        assert_eq!(r.readies().len(), 1);
        assert_eq!(r.source.downloads.load(Ordering::SeqCst), 1, "a ready update is not downloaded again");
        // nothing installed or restarted by itself
        assert!(r.source.installs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn automatic_download_off_waits_for_the_person() {
        let r = rig(InstallKind::SelfUpdate, None);
        r.auto.store(false, Ordering::SeqCst);
        *r.source.found.lock().unwrap() = found("0.3.0");
        r.up.check().await;
        assert_eq!(r.up.view().status, Status::Available { version: "0.3.0".into(), notes: Some("Faster sign-in".into()) });
        assert!(!r.up.view().auto_download);
        assert_eq!(r.source.downloads.load(Ordering::SeqCst), 0);
        assert!(r.up.download().await);
        assert_eq!(r.up.ready().as_deref(), Some("0.3.0"));
    }

    #[tokio::test]
    async fn manual_install_kind_only_points_to_the_page() {
        let r = rig(InstallKind::Manual, Some(Ok(answer("0.1.0"))));
        *r.source.found.lock().unwrap() = found("0.3.0");
        r.up.check().await;
        let v = r.up.view();
        assert_eq!(v.status, Status::Available { version: "0.3.0".into(), notes: Some("Faster sign-in".into()) });
        assert_eq!(v.install_kind, InstallKind::Manual);
        assert_eq!(v.download_url, "https://burrowser.com/mac");
        assert!(!r.up.download().await);
        assert_eq!(r.source.downloads.load(Ordering::SeqCst), 0);
        assert!(!r.up.install_on_exit());
    }

    #[tokio::test]
    async fn failures_are_shown_not_raised() {
        let r = rig(InstallKind::SelfUpdate, None);
        r.source.check_fails.store(true, Ordering::SeqCst);
        assert!(!r.up.check().await, "the timer retries sooner");
        assert_eq!(r.up.view().status, Status::Failed { error: crate::i18n::tr_in("en", CHECK_FAILED, &[]), version: None });
        r.source.check_fails.store(false, Ordering::SeqCst);
        *r.source.found.lock().unwrap() = found("0.3.0");
        *r.source.download_fails.lock().unwrap() = Some(SourceError::Damaged("bad signature".into()));
        r.up.check().await;
        assert_eq!(r.up.view().status, Status::Failed { error: crate::i18n::tr_in("en", DOWNLOAD_DAMAGED, &[]), version: Some("0.3.0".into()) });
        assert!(r.readies().is_empty());
        // Try again
        *r.source.download_fails.lock().unwrap() = None;
        assert!(r.up.download().await);
        assert_eq!(r.readies(), vec!["0.3.0".to_string()]);
    }

    #[tokio::test]
    async fn never_restarts_while_busy() {
        let r = rig(InstallKind::SelfUpdate, None);
        assert_eq!(r.up.restart(true, &Busy::default(), "en"), Err(RestartRefused::NotReady));
        *r.source.found.lock().unwrap() = found("0.3.0");
        r.up.check().await;
        // background work alone never installs or restarts
        assert!(r.source.installs.lock().unwrap().is_empty());
        let busy = Busy { browsers: 2, agents: 1, waiting: true };
        match r.up.restart(false, &busy, "en") {
            Err(RestartRefused::Confirm(t)) => {
                assert_eq!(t, "Restarting now will close 2 open browsers and stop 1 agent that is working. Your profiles and their sign-ins stay as they are.");
            }
            other => panic!("expected a confirmation, got {other:?}"),
        }
        assert!(matches!(r.up.restart(false, &Busy { waiting: true, ..Default::default() }, "en"), Err(RestartRefused::Confirm(_))));
        assert!(matches!(r.up.restart(false, &Busy { agents: 1, ..Default::default() }, "en"), Err(RestartRefused::Confirm(_))));
        assert!(r.source.installs.lock().unwrap().is_empty());
        // confirmed: goes ahead; the install (with relaunch) happens on the way out
        assert_eq!(r.up.restart(true, &busy, "en"), Ok(()));
        assert!(r.up.install_on_exit());
        assert_eq!(*r.source.installs.lock().unwrap(), vec![true]);
        // idle: no question asked
        let r = rig(InstallKind::SelfUpdate, None);
        *r.source.found.lock().unwrap() = found("0.3.0");
        r.up.check().await;
        assert_eq!(r.up.restart(false, &Busy::default(), "en"), Ok(()));
    }

    #[tokio::test]
    async fn installs_on_quit() {
        let r = rig(InstallKind::SelfUpdate, None);
        assert!(!r.up.install_on_exit(), "nothing downloaded, nothing to install");
        *r.source.found.lock().unwrap() = found("0.3.0");
        r.up.check().await;
        assert!(r.up.install_on_exit());
        // a plain quit installs without relaunching, and only once
        assert!(!r.up.install_on_exit());
        assert_eq!(*r.source.installs.lock().unwrap(), vec![false]);
    }

    #[tokio::test]
    async fn min_supported_forces_update() {
        let r = rig(InstallKind::SelfUpdate, Some(Ok(answer("0.2.1"))));
        r.up.check().await;
        let v = r.up.view();
        assert_eq!(v.required, Some(Required { min_supported: "0.2.1".into(), latest: "0.3.0".into() }));
        assert_eq!(v.download_url, "https://burrowser.com/mac");
        // supported: nothing asked
        let r = rig(InstallKind::SelfUpdate, Some(Ok(answer("0.2.0"))));
        r.up.check().await;
        assert_eq!(r.up.view().required, None);
        // website unreachable: no block, the update check still runs
        let r = rig(InstallKind::SelfUpdate, Some(Err("connection refused".into())));
        *r.source.found.lock().unwrap() = found("0.3.0");
        assert!(r.up.check().await);
        assert_eq!(r.up.view().required, None);
        assert_eq!(r.up.view().download_url, FALLBACK_DOWNLOAD_PAGE);
        assert_eq!(r.up.ready().as_deref(), Some("0.3.0"));
    }

    #[tokio::test]
    async fn updates_off_checks_nothing() {
        let signals = Arc::new(Mutex::new(vec![]));
        let up = AppUpdater::new(UpdaterOptions {
            current_version: "0.2.0".into(),
            kind: InstallKind::SelfUpdate,
            source: None,
            site: Some(Arc::new(FakeSite(Ok(answer("9.0.0"))))),
            auto_download: Arc::new(|| true),
            notify: { let s = signals.clone(); Arc::new(move |sig| s.lock().unwrap().push(sig)) },
            now_ms: Arc::new(|| 0),
        });
        assert!(!up.enabled());
        assert!(up.check().await);
        assert_eq!(up.view().status, Status::Off);
        assert_eq!(up.view().required, None, "the website is not asked either");
        assert!(signals.lock().unwrap().is_empty());
        assert!(!up.install_on_exit());
    }

    #[test]
    fn install_kind_by_bundle() {
        let env = |os, bundle, appimage, in_app_bundle| InstallEnv { os, bundle, appimage, in_app_bundle };
        use InstallKind::*;
        assert_eq!(install_kind(&env("macos", Some(BundleType::App), false, true)), SelfUpdate);
        assert_eq!(install_kind(&env("macos", Some(BundleType::App), false, false)), Manual, "a bare development binary");
        assert_eq!(install_kind(&env("windows", Some(BundleType::Nsis), false, false)), SelfUpdate);
        assert_eq!(install_kind(&env("windows", Some(BundleType::Msi), false, false)), Manual);
        assert_eq!(install_kind(&env("windows", None, false, false)), Manual);
        assert_eq!(install_kind(&env("linux", Some(BundleType::AppImage), true, false)), SelfUpdate);
        assert_eq!(install_kind(&env("linux", Some(BundleType::AppImage), false, false)), Manual);
        assert_eq!(install_kind(&env("linux", Some(BundleType::Deb), true, false)), Manual);
        assert_eq!(install_kind(&env("linux", Some(BundleType::Rpm), false, false)), Manual);
        assert_eq!(install_kind(&env("linux", None, false, false)), Manual);
    }

    #[test]
    fn versions_platforms_and_pages() {
        assert!(version_below("0.1.0", "0.2.0"));
        assert!(version_below("0.2.0-beta.1", "0.2.0"));
        assert!(!version_below("0.2.0", "0.2.0"));
        assert!(!version_below("1.0.0", "0.9.9"));
        assert!(version_below("0.9.0", "0.10.0"));
        assert!(!version_below("0.1.0", "garbage"));
        assert_eq!(site_platform("macos", "aarch64"), Some("darwin-aarch64"));
        assert_eq!(site_platform("windows", "x86_64"), Some("windows-x86_64"));
        assert_eq!(site_platform("linux", "aarch64"), None);
        assert_eq!(download_page(Some("https://burrowser.com/linux")), "https://burrowser.com/linux");
        assert_eq!(download_page(Some("javascript:alert(1)")), FALLBACK_DOWNLOAD_PAGE);
        assert_eq!(download_page(None), FALLBACK_DOWNLOAD_PAGE);
        let a: SiteAnswer = serde_json::from_str(r#"{"latest":"0.3.0","minSupported":"0.1.0","downloadUrl":null,"notes":null,"status":"ok"}"#).unwrap();
        assert_eq!(a.min_supported, "0.1.0");
    }

    #[test]
    fn confirm_text_reads_naturally() {
        assert_eq!(Busy::default().confirm_text("en"), None);
        assert_eq!(
            Busy { browsers: 1, ..Default::default() }.confirm_text("en").unwrap(),
            "Restarting now will close 1 open browser. Your profiles and their sign-ins stay as they are."
        );
        assert_eq!(
            Busy { agents: 2, waiting: true, ..Default::default() }.confirm_text("en").unwrap(),
            "Restarting now will stop 2 agents that are working and cancel what an agent is waiting on you for. Your profiles and their sign-ins stay as they are."
        );
    }

    #[test]
    fn view_serializes_for_the_ui() {
        let r = rig(InstallKind::SelfUpdate, None);
        let v = serde_json::to_value(r.up.view()).unwrap();
        assert_eq!(v["status"]["state"], "idle");
        assert_eq!(v["installKind"], "self");
        assert_eq!(v["currentVersion"], "0.2.0");
        assert_eq!(v["autoDownload"], true);
        let s = serde_json::to_value(Status::Downloading { version: "0.3.0".into(), received: 1, total: Some(2) }).unwrap();
        assert_eq!(s, serde_json::json!({"state": "downloading", "version": "0.3.0", "received": 1, "total": 2}));
        let s = serde_json::to_value(Status::UpToDate).unwrap();
        assert_eq!(s["state"], "upToDate");
        for k in [CHECK_FAILED, DOWNLOAD_FAILED, DOWNLOAD_DAMAGED] {
            let t = crate::i18n::tr_in("en", k, &[]);
            assert!(!t.is_empty());
            assert!(!t.contains('\u{2014}') && !t.contains('\u{2013}') && !t.contains('!'));
        }
    }
}

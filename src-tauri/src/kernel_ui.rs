//! What Settings and onboarding show about managed browser engines, and the download progress
//! that flows from the install callback to the UI (`bw://kernel`) and the tray.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use burrowser_core::engine::kernel_manager::{ensure_active, CheckOutcome, Fallback, KernelManager, Selection, MIN_KERNEL_MAJOR};
use burrowser_core::engine::kernels::{version_key, InstalledKernel, KernelCatalog, KernelError};
use serde::Serialize;
use tauri::Emitter;

use crate::i18n::tr_in;
use crate::shell::{CmdError, Shell};

/// Download progress, done and failed. Payload: [`KernelEvent`].
pub const EV_KERNEL: &str = "bw://kernel";
/// At most this often a progress event goes out (about 4 a second).
pub const PROGRESS_EVERY: Duration = Duration::from_millis(250);
/// Catalog versions listed under Settings "Advanced", newest first.
const AVAILABLE_SHOWN: usize = 10;

/// An engine download in progress, or the last one that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelDownload {
    /// No usable engine yet: onboarding shows this one, and opening a browser waits for it.
    pub first: bool,
    /// The version being downloaded, when known (an update check learns it only from the catalog).
    pub version: Option<String>,
    pub received: u64,
    pub total: Option<u64>,
    /// Why it failed, in plain words. None while it runs.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum KernelEvent {
    Progress { download: KernelDownload },
    /// The download (or the check) ended well; `version` is what was installed, if anything.
    Done { version: Option<String> },
    Failed { download: KernelDownload },
}

#[derive(Default)]
struct ActivityState {
    current: Option<KernelDownload>,
    last_sent: Option<Instant>,
}

/// The one engine download the UI follows. Pure state: the caller emits the events it returns.
#[derive(Default)]
pub struct KernelActivity {
    inner: Mutex<ActivityState>,
}

impl KernelActivity {
    pub fn current(&self) -> Option<KernelDownload> {
        self.inner.lock().unwrap().current.clone()
    }

    /// Whether a download is running (not failed).
    pub fn running(&self) -> bool {
        self.current().is_some_and(|d| d.error.is_none())
    }

    /// A download starts; its first event goes out at once.
    pub fn start(&self, now: Instant, first: bool, version: Option<String>) -> KernelEvent {
        let mut s = self.inner.lock().unwrap();
        let d = KernelDownload { first, version, received: 0, total: None, error: None };
        s.current = Some(d.clone());
        s.last_sent = Some(now);
        KernelEvent::Progress { download: d }
    }

    /// Bytes arrived. Returns an event at most every [`PROGRESS_EVERY`]; the last chunk of a
    /// known size always gets one.
    pub fn progress(&self, now: Instant, received: u64, total: Option<u64>) -> Option<KernelEvent> {
        let mut s = self.inner.lock().unwrap();
        let d = s.current.get_or_insert(KernelDownload { first: false, version: None, received: 0, total: None, error: None });
        d.received = received;
        d.total = total;
        d.error = None;
        let d = d.clone();
        let finished = total.is_some_and(|t| received >= t);
        let due = s.last_sent.is_none_or(|t| now.duration_since(t) >= PROGRESS_EVERY);
        if !(due || finished) {
            return None;
        }
        s.last_sent = Some(now);
        Some(KernelEvent::Progress { download: d })
    }

    pub fn done(&self, version: Option<String>) -> KernelEvent {
        let mut s = self.inner.lock().unwrap();
        s.current = None;
        s.last_sent = None;
        KernelEvent::Done { version }
    }

    pub fn failed(&self, first: bool, message: String) -> KernelEvent {
        let mut s = self.inner.lock().unwrap();
        let mut d = s.current.take().unwrap_or(KernelDownload { first, version: None, received: 0, total: None, error: None });
        d.first = d.first || first;
        d.error = Some(message);
        s.current = Some(d.clone());
        s.last_sent = None;
        KernelEvent::Failed { download: d }
    }
}

/// The tray line while an engine downloads; None otherwise (also after a failure).
pub fn tray_line(lang: &str, d: Option<&KernelDownload>) -> Option<String> {
    let d = d.filter(|d| d.error.is_none())?;
    let (plain, with_percent) = if d.first { ("tray.engine.first", "tray.engine.firstPercent") } else { ("tray.engine.update", "tray.engine.updatePercent") };
    Some(match percent(d) {
        Some(p) => crate::i18n::tr_in(lang, with_percent, &[("percent", &p.to_string())]),
        None => crate::i18n::tr_in(lang, plain, &[]),
    })
}

fn percent(d: &KernelDownload) -> Option<u64> {
    d.total.filter(|t| *t > 0).map(|t| (d.received.min(t) * 100) / t)
}

/// What opening a browser says while the first engine download runs.
pub fn open_wait(lang: &str, d: Option<&KernelDownload>) -> Option<String> {
    d.filter(|d| d.first && d.error.is_none()).map(|_| tr_in(lang, "err.engine.stillPreparing", &[]))
}

/// A kernel error in the person's words, with the next step.
pub fn error_text(lang: &str, e: &KernelError) -> String {
    let t = |key: &str| tr_in(lang, key, &[]);
    match e {
        KernelError::KernelCatalogUnavailable(_) | KernelError::Download(_) => t("err.engine.unreachable"),
        KernelError::UnsafeEntry(_) | KernelError::TooLarge(_) | KernelError::Archive(_) | KernelError::Signature { .. } => {
            t("err.engine.damaged")
        }
        KernelError::ExeMissing { dir, .. } => tr_in(lang, "err.engine.exeMissing", &[("dir", dir.as_str())]),
        KernelError::LockTimeout(_) => t("err.engine.lockTimeout"),
        KernelError::UnsupportedPlatform => t("err.engine.unsupportedPlatform"),
        KernelError::NoKernel => t("err.engine.noKernel"),
        KernelError::NotInstalled(_) => t("err.engine.notInstalled"),
        KernelError::NotOffered(_) => t("err.engine.notOffered"),
        KernelError::TooOld { min, .. } => tr_in(lang, "err.engine.tooOld", &[("min", &min.to_string())]),
        KernelError::ActiveKernel(_) => t("err.engine.active"),
        KernelError::KernelInUse(_) => t("err.engine.inUse"),
        KernelError::InvalidRelease(_) => t("err.engine.invalidRelease"),
        KernelError::Dist(e) => tr_in(lang, "err.engine.dist", &[("detail", &e.to_string())]),
        KernelError::Io(e) => tr_in(lang, "err.engine.io", &[("detail", &e.to_string())]),
    }
}

pub fn cmd_error(e: &KernelError) -> CmdError {
    let code = match e {
        KernelError::ActiveKernel(_) => "kernel_active",
        KernelError::KernelInUse(_) => "kernel_in_use",
        KernelError::NotInstalled(_) | KernelError::NotOffered(_) => "not_found",
        _ => "kernel",
    };
    CmdError::new(code, error_text(crate::i18n::lang(), e))
}

// ---------- the Settings view ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledView {
    pub id: String,
    pub version: String,
    pub label: String,
    /// None when it could not be measured.
    pub size_bytes: Option<u64>,
    /// The next browser launches with it (when no update waits).
    pub active: bool,
    /// Downloaded; browsers switch to it the next time none is open.
    pub pending: bool,
    pub pinned: bool,
    /// Kept to go back to if a newer one fails to start.
    pub previous: bool,
    /// A running browser uses it.
    pub in_use: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseView {
    pub id: String,
    pub version: String,
    pub label: String,
    pub installed: bool,
}

/// `kernel_catalog`: everything the "Browser engine" section shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelCatalogView {
    /// Burrowser downloads and updates the engine itself. False when the engine comes from
    /// BURROWSER_KERNEL, a development build, or the app runs in preview mode.
    pub managed: bool,
    pub active: Option<String>,
    /// Unix ms of the last finished update check.
    pub last_checked_at: Option<i64>,
    pub auto_update: bool,
    pub pinned: Option<String>,
    /// Newest first.
    pub installed: Vec<InstalledView>,
    /// Versions offered for this computer that this Burrowser can use, newest first.
    pub available: Vec<ReleaseView>,
    /// Why the list of versions could not be read.
    pub catalog_error: Option<String>,
    pub download: Option<KernelDownload>,
    pub last_fallback: Option<Fallback>,
}

impl KernelCatalogView {
    pub fn unmanaged(auto_update: bool, download: Option<KernelDownload>) -> Self {
        Self {
            managed: false,
            active: None,
            last_checked_at: None,
            auto_update,
            pinned: None,
            installed: vec![],
            available: vec![],
            catalog_error: None,
            download,
            last_fallback: None,
        }
    }
}

pub struct ViewInputs<'a> {
    pub selection: &'a Selection,
    pub installed: &'a [InstalledKernel],
    pub sizes: &'a HashMap<String, u64>,
    pub in_use: &'a HashSet<String>,
    pub catalog: Result<&'a KernelCatalog, String>,
    pub auto_update: bool,
    pub download: Option<KernelDownload>,
}

pub fn build_view(i: ViewInputs<'_>) -> KernelCatalogView {
    let sel = i.selection;
    let mut probe = sel.clone();
    let active = ensure_active(&mut probe, i.installed);
    let is = |slot: &Option<String>, id: &str| slot.as_deref() == Some(id);
    let mut installed: Vec<InstalledView> = i
        .installed
        .iter()
        .map(|k| InstalledView {
            id: k.id.clone(),
            version: k.version.clone(),
            label: k.label.clone(),
            size_bytes: i.sizes.get(&k.id).copied(),
            active: is(&active, &k.id),
            pending: is(&sel.pending, &k.id),
            pinned: is(&sel.pinned, &k.id),
            previous: is(&sel.previous, &k.id),
            in_use: i.in_use.contains(&k.id),
        })
        .collect();
    installed.sort_by(|a, b| {
        let (ka, kb) = (i.installed.iter().find(|k| k.id == a.id), i.installed.iter().find(|k| k.id == b.id));
        let key = |k: Option<&InstalledKernel>| k.map(|k| (version_key(&k.version), k.build.clone()));
        key(kb).cmp(&key(ka))
    });
    let (available, catalog_error) = match i.catalog {
        Ok(c) => (
            c.releases()
                .iter()
                .filter(|r| r.major() >= MIN_KERNEL_MAJOR)
                .take(AVAILABLE_SHOWN)
                .map(|r| ReleaseView {
                    id: r.id(),
                    version: r.version.clone(),
                    label: r.label.clone(),
                    installed: i.installed.iter().any(|k| k.id == r.id()),
                })
                .collect(),
            None,
        ),
        Err(e) => (vec![], Some(e)),
    };
    KernelCatalogView {
        managed: true,
        active,
        last_checked_at: sel.last_checked_at,
        auto_update: i.auto_update,
        pinned: sel.pinned.clone(),
        installed,
        available,
        catalog_error,
        download: i.download,
        last_fallback: sel.last_fallback.clone(),
    }
}

/// Bytes of the files under `dir`, without following links.
pub fn dir_size(dir: &Path) -> Option<u64> {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).ok()?.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total += meta.len();
            }
        }
    }
    Some(total)
}

// ---------- wiring to the shell ----------

impl Shell {
    fn auto_update(&self) -> bool {
        self.settings.lock().unwrap().kernel_auto_update
    }

    fn send_kernel(&self, ev: &KernelEvent) {
        let _ = self.app.emit(EV_KERNEL, ev);
        crate::tray::set_engine_line(&self.app, tray_line(crate::i18n::lang(), self.kernel_activity.current().as_ref()));
    }

    /// Sends a progress event when the throttle allows.
    fn kernel_progress(&self, received: u64, total: Option<u64>) {
        if let Some(ev) = self.kernel_activity.progress(Instant::now(), received, total) {
            self.send_kernel(&ev);
        }
    }

    /// The download ended: the event, then the state (Settings, open buttons, tray).
    fn kernel_finished(&self, ev: KernelEvent) {
        self.send_kernel(&ev);
        self.broadcast();
    }

    /// What Settings shows. Reads the catalog from its cache within the hour.
    pub async fn kernel_view(&self) -> KernelCatalogView {
        let download = self.kernel_activity.current();
        let Some(m) = self.kernels.clone() else {
            return KernelCatalogView::unmanaged(self.auto_update(), download);
        };
        let catalog = m.store().catalog(false).await.map_err(|e| error_text(crate::i18n::lang(), &e));
        let m2 = m.clone();
        let local = tauri::async_runtime::spawn_blocking(move || {
            let installed = m2.store().installed();
            let sizes: HashMap<String, u64> =
                installed.iter().filter_map(|k| dir_size(&m2.store().kernel_dir(k)).map(|n| (k.id.clone(), n))).collect();
            (m2.selection().unwrap_or_default(), installed, sizes)
        })
        .await;
        let (selection, installed, sizes) = local.unwrap_or_default();
        build_view(ViewInputs {
            selection: &selection,
            installed: &installed,
            sizes: &sizes,
            in_use: &m.in_use(),
            catalog: catalog.as_ref().map_err(Clone::clone),
            auto_update: self.auto_update(),
            download,
        })
    }

    pub fn kernel_manager(&self) -> Result<Arc<KernelManager>, CmdError> {
        self.kernels.clone().ok_or_else(|| {
            CmdError::new("not_managed", crate::i18n::tr("err.engine.notManaged", &[]))
        })
    }
}

/// One update check with its download shown in onboarding, Settings and the tray. `force`
/// skips the catalog cache (Settings "Check for updates"). The first download (no usable
/// engine yet) is shown from the start and its failure is kept for "Try again"; an update
/// shows up once bytes arrive, and a failed check before any download only logs.
pub async fn run_check(shell: &Arc<Shell>, mgr: &Arc<KernelManager>, force: bool) -> Result<CheckOutcome, KernelError> {
    let first = mgr.active().is_none();
    if first {
        let ev = shell.kernel_activity.start(Instant::now(), true, None);
        shell.send_kernel(&ev);
    }
    let sink = shell.clone();
    let r = crate::kernel::check_now(mgr, shell.auto_update(), force, move |got, total| sink.kernel_progress(got, total)).await;
    let started = shell.kernel_activity.current().is_some();
    match &r {
        Ok(o) => match &o.installed {
            Some((k, _)) => shell.kernel_finished(shell.kernel_activity.done(Some(k.version.clone()))),
            // another check (the timer, a second click) may have installed it meanwhile
            None if first && mgr.active().is_none() => {
                let e = KernelError::UnsupportedPlatform;
                shell.kernel_finished(shell.kernel_activity.failed(true, error_text(crate::i18n::lang(), &e)));
            }
            None if started => shell.kernel_finished(shell.kernel_activity.done(None)),
            None => {}
        },
        Err(e) if first || started => shell.kernel_finished(shell.kernel_activity.failed(first, error_text(crate::i18n::lang(), e))),
        Err(_) => {}
    }
    r
}

/// Settings "Use this version" for a version not downloaded yet: download it, then pin it.
pub async fn install(shell: &Arc<Shell>, mgr: &Arc<KernelManager>, id: &str) -> Result<InstalledKernel, KernelError> {
    let first = mgr.active().is_none();
    let version = id.split_once('-').map(|(v, _)| v.to_string()).unwrap_or_else(|| id.to_string());
    let ev = shell.kernel_activity.start(Instant::now(), first, Some(version));
    shell.send_kernel(&ev);
    let sink = shell.clone();
    let r = mgr.install_version(id, move |got, total| sink.kernel_progress(got, total)).await;
    match &r {
        Ok(k) => shell.kernel_finished(shell.kernel_activity.done(Some(k.version.clone()))),
        Err(e) => shell.kernel_finished(shell.kernel_activity.failed(first, error_text(crate::i18n::lang(), e))),
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrowser_core::engine::kernels::Platform;

    fn inst(version: &str) -> InstalledKernel {
        let plat = Platform::current().unwrap();
        InstalledKernel {
            id: format!("{version}-b1"),
            version: version.into(),
            build: "b1".into(),
            label: format!("Chrome {}", version.split('.').next().unwrap()),
            platform: plat.manifest_key().into(),
            exe_rel_path: plat.default_exe_rel_path().into(),
            installed_at: 0,
        }
    }

    fn catalog(versions: &[&str]) -> KernelCatalog {
        let plat = Platform::current().unwrap().manifest_key();
        let rows: Vec<serde_json::Value> = versions
            .iter()
            .map(|v| serde_json::json!({"version": v, "platform": plat, "download_url": format!("k{v}.zip"), "build": "b1"}))
            .collect();
        KernelCatalog::parse(&serde_json::to_vec(&serde_json::json!({ "versions": rows })).unwrap(), Platform::current().unwrap()).unwrap()
    }

    #[test]
    fn progress_events_are_throttled() {
        let a = KernelActivity::default();
        let t0 = Instant::now();
        assert!(matches!(a.start(t0, true, None), KernelEvent::Progress { download } if download.first && download.received == 0));
        // Chunks arrive every 10 ms for one second: about four events, not a hundred.
        let mut sent = 0;
        for i in 1..=100u64 {
            if a.progress(t0 + Duration::from_millis(10 * i), i * 1000, Some(200_000)).is_some() {
                sent += 1;
            }
        }
        assert!((3..=5).contains(&sent), "sent {sent}");
        assert_eq!(a.current().unwrap().received, 100_000);
        // The last chunk always goes out, even right after another event.
        let last = a.progress(t0 + Duration::from_millis(1001), 200_000, Some(200_000));
        assert!(matches!(last, Some(KernelEvent::Progress { download }) if download.received == 200_000));
        assert!(a.running());
        assert_eq!(a.done(Some("158.0.1.1".into())), KernelEvent::Done { version: Some("158.0.1.1".into()) });
        assert_eq!(a.current(), None);
    }

    #[test]
    fn a_failure_is_kept_with_its_reason_until_the_next_attempt() {
        let a = KernelActivity::default();
        a.start(Instant::now(), true, None);
        a.progress(Instant::now(), 10, Some(100));
        let KernelEvent::Failed { download } = a.failed(true, "Burrowser couldn't reach the download server.".into()) else { panic!() };
        assert_eq!((download.first, download.received), (true, 10));
        assert!(download.error.is_some());
        assert!(!a.running());
        assert_eq!(tray_line("en", a.current().as_ref()), None);
        assert_eq!(open_wait("en", a.current().as_ref()), None);
        // "Try again" starts over without the old reason.
        a.start(Instant::now(), true, None);
        assert_eq!(a.current().unwrap().error, None);
    }

    #[test]
    fn tray_line_and_open_wait() {
        let mut d = KernelDownload { first: true, version: None, received: 42, total: Some(100), error: None };
        assert_eq!(tray_line("en", Some(&d)).as_deref(), Some("Getting the browser engine ready: 42%"));
        assert!(open_wait("en", Some(&d)).unwrap().contains("getting the browser engine ready"));
        d.total = None;
        assert_eq!(tray_line("en", Some(&d)).as_deref(), Some("Getting the browser engine ready"));
        d.first = false;
        d.total = Some(200);
        assert_eq!(tray_line("en", Some(&d)).as_deref(), Some("Downloading a browser engine update: 21%"));
        // An update downloading never holds up a browser: the current engine still works.
        assert_eq!(open_wait("en", Some(&d)), None);
        assert_eq!(tray_line("en", None), None);
    }

    #[test]
    fn errors_read_as_next_steps() {
        assert_eq!(cmd_error(&KernelError::ActiveKernel("x".into())).code, "kernel_active");
        assert_eq!(
            cmd_error(&KernelError::KernelInUse("x".into())).message,
            "A browser is still running on this version. Close it, then try again."
        );
        assert!(error_text("en", &KernelError::Download("timeout".into())).contains("Check your internet connection"));
        let all = [
            error_text("en", &KernelError::Archive("x".into())),
            error_text("en", &KernelError::NoKernel),
            error_text("en", &KernelError::TooOld { version: "157".into(), min: 158 }),
            error_text("en", &KernelError::Io(std::io::Error::other("disk full"))),
        ];
        for t in all {
            assert!(t.ends_with('.') && t.chars().next().unwrap().is_uppercase(), "{t}");
            assert!(!t.contains('\u{2014}') && !t.contains('\u{2013}'));
        }
    }

    #[test]
    fn view_lists_installed_and_offered_versions() {
        let (a, b, c) = (inst("158.0.1.1"), inst("158.0.2.2"), inst("159.0.0.1"));
        let sel = Selection {
            active: Some(b.id.clone()),
            previous: Some(a.id.clone()),
            pending: Some(c.id.clone()),
            pinned: Some(c.id.clone()),
            last_checked_at: Some(1_700_000_000_000),
            ..Default::default()
        };
        let sizes = HashMap::from([(b.id.clone(), 512_000_000u64)]);
        let in_use = HashSet::from([a.id.clone()]);
        let cat = catalog(&["157.0.0.9", "158.0.2.2", "159.0.0.1", "160.0.0.1"]);
        let v = build_view(ViewInputs {
            selection: &sel,
            installed: &[a.clone(), c.clone(), b.clone()],
            sizes: &sizes,
            in_use: &in_use,
            catalog: Ok(&cat),
            auto_update: true,
            download: None,
        });
        assert!(v.managed);
        assert_eq!(v.active.as_deref(), Some(b.id.as_str()));
        assert_eq!(v.last_checked_at, Some(1_700_000_000_000));
        let order: Vec<&str> = v.installed.iter().map(|k| k.id.as_str()).collect();
        assert_eq!(order, [c.id.as_str(), b.id.as_str(), a.id.as_str()]);
        let (vc, vb, va) = (&v.installed[0], &v.installed[1], &v.installed[2]);
        assert!(vc.pending && vc.pinned && !vc.active);
        assert!(vb.active && vb.size_bytes == Some(512_000_000));
        assert!(va.previous && va.in_use && va.size_bytes.is_none());
        // 157 is never offered: this Burrowser can't use it.
        let offered: Vec<(&str, bool)> = v.available.iter().map(|r| (r.version.as_str(), r.installed)).collect();
        assert_eq!(offered, [("160.0.0.1", false), ("159.0.0.1", true), ("158.0.2.2", true)]);

        let offline = build_view(ViewInputs {
            selection: &sel,
            installed: std::slice::from_ref(&b),
            sizes: &sizes,
            in_use: &HashSet::new(),
            catalog: Err("Burrowser couldn't reach the download server.".into()),
            auto_update: false,
            download: None,
        });
        assert!(offline.available.is_empty());
        assert!(offline.catalog_error.is_some());
        assert!(!offline.auto_update);
    }

    #[test]
    fn view_serializes_camel_case() {
        let j = serde_json::to_value(KernelCatalogView::unmanaged(true, None)).unwrap();
        assert_eq!(j["managed"], false);
        assert_eq!(j["autoUpdate"], true);
        assert!(j["lastCheckedAt"].is_null());
        let ev = KernelEvent::Progress { download: KernelDownload { first: true, version: None, received: 1, total: Some(2), error: None } };
        let j = serde_json::to_value(ev).unwrap();
        assert_eq!(j["kind"], "progress");
        assert_eq!(j["download"]["first"], true);
        assert_eq!(serde_json::to_value(KernelEvent::Done { version: None }).unwrap()["kind"], "done");
    }

    #[test]
    fn measures_a_kernel_dir() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("a/b")).unwrap();
        std::fs::write(d.path().join("a/b/f"), vec![0u8; 1000]).unwrap();
        std::fs::write(d.path().join("g"), vec![0u8; 24]).unwrap();
        assert_eq!(dir_size(d.path()), Some(1024));
        assert_eq!(dir_size(&d.path().join("missing")), None);
    }
}

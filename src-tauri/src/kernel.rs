//! Which engine the shell hands to the core, and when it checks for engine updates.
//!
//! Order: env `BURROWSER_KERNEL`, then (debug builds only) the local development build if it
//! exists, then the managed engine (downloaded and updated by Burrowser, the `active` entry of
//! `<data dir>/kernels/installed.json`). Settings shows which one was picked.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use burrowser_core::engine::kernel_manager::{self, CheckOutcome, KernelManager, CHECK_INTERVAL, FIRST_CHECK_DELAY};
use burrowser_core::engine::kernels::KernelError;

pub const KERNEL_ENV: &str = "BURROWSER_KERNEL";

/// How often the update timer looks at the clock. Wall-clock based, so a computer that slept
/// through a due time checks soon after it wakes.
const TICK: std::time::Duration = std::time::Duration::from_secs(30);

/// Where the chosen engine path came from. Serialized into `KernelStatus.source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelSource {
    Env,
    Dev,
    Managed,
}

impl KernelSource {
    pub fn as_str(self) -> &'static str {
        match self {
            KernelSource::Env => "env",
            KernelSource::Dev => "dev",
            KernelSource::Managed => "managed",
        }
    }
}

/// The local Release build of the engine (macOS arm64, debug builds of Burrowser only).
#[cfg(debug_assertions)]
pub fn dev_path(home: &Path) -> Option<PathBuf> {
    cfg!(target_os = "macos").then(|| home.join("chromium-build/v158/src/out/Release-arm64/Chromium.app/Contents/MacOS/Chromium"))
}

/// Release builds never look for a development engine.
#[cfg(not(debug_assertions))]
pub fn dev_path(_home: &Path) -> Option<PathBuf> {
    None
}

/// The engine path and its source. `Managed` with no path: no engine is installed yet.
pub fn resolve(
    env: Option<String>,
    home: &Path,
    exists: impl Fn(&Path) -> bool,
    managed: impl FnOnce() -> Option<PathBuf>,
) -> (Option<PathBuf>, KernelSource) {
    if let Some(e) = env.filter(|e| !e.trim().is_empty()) {
        return (Some(PathBuf::from(e.trim())), KernelSource::Env);
    }
    if let Some(d) = dev_path(home).filter(|p| exists(p)) {
        return (Some(d), KernelSource::Dev);
    }
    (managed(), KernelSource::Managed)
}

/// Resolution against this computer; managed engines live under `data_dir`.
pub fn choose(data_dir: &Path) -> (Option<PathBuf>, KernelSource) {
    resolve(std::env::var(KERNEL_ENV).ok(), &dirs::home_dir().unwrap_or_default(), |p| p.is_file(), || {
        kernel_manager::active_exe(data_dir)
    })
}

/// First wait before trying again after a failed check; doubles per failure up to [`RETRY_MAX`].
pub const RETRY_FIRST: Duration = Duration::from_secs(5 * 60);
pub const RETRY_MAX: Duration = Duration::from_secs(6 * 60 * 60);

/// Wait after the `failures`-th failed check in a row (1-based).
pub fn retry_delay(failures: u32) -> Duration {
    let factor = 1u32.checked_shl(failures.saturating_sub(1)).unwrap_or(u32::MAX);
    RETRY_FIRST.checked_mul(factor).map_or(RETRY_MAX, |d| d.min(RETRY_MAX))
}

/// When the update timer checks: [`check_due`] after successes, [`retry_delay`] after failures,
/// so a first run without a network does not wait a day for its engine.
#[derive(Debug, Clone)]
pub struct UpdateTimer {
    started: SystemTime,
    last_ok: Option<SystemTime>,
    failures: u32,
    retry_at: Option<SystemTime>,
    first: Duration,
    every: Duration,
}

impl UpdateTimer {
    /// The engine schedule: [`FIRST_CHECK_DELAY`] after start, then every [`CHECK_INTERVAL`].
    pub fn new(started: SystemTime) -> Self {
        Self::with_schedule(started, FIRST_CHECK_DELAY, CHECK_INTERVAL)
    }

    /// First check `first` after start, then every `every` after the last good one (the app
    /// update timer uses its own schedule with the same retry rules).
    pub fn with_schedule(started: SystemTime, first: Duration, every: Duration) -> Self {
        Self { started, last_ok: None, failures: 0, retry_at: None, first, every }
    }

    pub fn due(&self, now: SystemTime) -> bool {
        match self.retry_at {
            Some(at) => now >= at,
            None => due_after(self.started, self.last_ok, now, self.first, self.every),
        }
    }

    pub fn record(&mut self, now: SystemTime, ok: bool) {
        if ok {
            self.last_ok = Some(now);
            self.failures = 0;
            self.retry_at = None;
        } else {
            self.failures += 1;
            self.retry_at = Some(now + retry_delay(self.failures));
        }
    }
}

/// Where managed engines are stored: `BURROWSER_DATA_DIR` when set (development and tests),
/// else the per-machine local data dir (`%LOCALAPPDATA%\Burrowser`, `~/.local/share/Burrowser`,
/// `~/Library/Application Support/Burrowser`), never the roaming profile or `~/.config`.
pub fn kernels_data_dir() -> PathBuf {
    kernels_data_dir_from(std::env::var_os("BURROWSER_DATA_DIR"), dirs::data_local_dir(), &crate::token::data_dir())
}

pub fn kernels_data_dir_from(env: Option<std::ffi::OsString>, local: Option<PathBuf>, fallback: &Path) -> PathBuf {
    if let Some(d) = env.filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    local.map(|l| l.join("Burrowser")).unwrap_or_else(|| fallback.to_path_buf())
}

/// Whether an update check is due: [`FIRST_CHECK_DELAY`] after start, then every
/// [`CHECK_INTERVAL`] after the last one. A clock that went back counts as due.
pub fn check_due(started: SystemTime, last: Option<SystemTime>, now: SystemTime) -> bool {
    due_after(started, last, now, FIRST_CHECK_DELAY, CHECK_INTERVAL)
}

/// [`check_due`] with any schedule: `first` after start, then `every` after the last check.
pub fn due_after(started: SystemTime, last: Option<SystemTime>, now: SystemTime, first: Duration, every: Duration) -> bool {
    match last {
        None => now.duration_since(started).is_ok_and(|d| d >= first),
        Some(l) => now.duration_since(l).map_or(true, |d| d >= every),
    }
}

/// One update check, logged. `auto_update` is the `kernelAutoUpdate` setting; `force` skips the
/// manifest cache (Settings "Check for updates"); `on_progress(bytes, total)` follows a download.
pub async fn check_now<F>(mgr: &Arc<KernelManager>, auto_update: bool, force: bool, on_progress: F) -> Result<CheckOutcome, KernelError>
where
    F: FnMut(u64, Option<u64>) + Send,
{
    match mgr.check_for_updates(auto_update, force, on_progress).await {
        Ok(o) => {
            if let Some((k, then)) = &o.installed {
                log::info!("browser engine {} installed ({then:?})", k.id);
            }
            if !o.removed.is_empty() {
                log::info!("old browser engines deleted: {}", o.removed.join(", "));
            }
            Ok(o)
        }
        Err(e) => {
            log::warn!("browser engine update check failed: {e}");
            Err(e)
        }
    }
}

/// The background timer: first check 30 s after start (at once when `now` is set, for a first
/// run without an engine), then daily; after a failure again in 5 min, doubling up to 6 h.
/// `check` runs one check and says whether it worked; it reads the auto update setting itself,
/// so a Settings change applies to the next one.
pub fn spawn_update_checks<F, Fut>(now: bool, check: F)
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = bool> + Send,
{
    spawn_checks(UpdateTimer::new(SystemTime::now()), now, check);
}

/// Runs `check` whenever `timer` says it is due (and once at once when `now` is set).
pub fn spawn_checks<F, Fut>(mut timer: UpdateTimer, now: bool, check: F)
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = bool> + Send,
{
    tauri::async_runtime::spawn(async move {
        if now {
            let ok = check().await;
            timer.record(SystemTime::now(), ok);
        }
        loop {
            tokio::time::sleep(TICK).await;
            if !timer.due(SystemTime::now()) {
                continue;
            }
            let ok = check().await;
            timer.record(SystemTime::now(), ok);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_order() {
        let home = Path::new("/home/u");
        let managed = || Some(PathBuf::from("/data/kernels/158.0.1.1-b1/chrome"));
        assert_eq!(resolve(Some(" /opt/engine ".into()), home, |_| true, managed), (Some(PathBuf::from("/opt/engine")), KernelSource::Env));
        let (p, s) = resolve(Some("  ".into()), home, |_| true, managed);
        if cfg!(all(debug_assertions, target_os = "macos")) {
            assert_eq!((p, s), (dev_path(home), KernelSource::Dev));
        } else {
            assert_eq!((p, s), (managed(), KernelSource::Managed));
        }
        assert_eq!(resolve(None, home, |_| false, managed), (managed(), KernelSource::Managed));
        assert_eq!(resolve(None, home, |_| false, || None), (None, KernelSource::Managed));
        assert_eq!(KernelSource::Managed.as_str(), "managed");
    }

    #[test]
    fn managed_engine_comes_from_the_active_entry() {
        let data = tempfile::tempdir().unwrap();
        assert_eq!(kernel_manager::active_exe(data.path()), None);
        let plat = burrowser_core::engine::kernels::Platform::current().unwrap();
        let rel = plat.default_exe_rel_path();
        for id in ["158.0.1.1-b1", "158.0.2.2-b1"] {
            let exe = data.path().join("kernels").join(id).join(rel);
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::write(exe, b"x").unwrap();
        }
        let row = |id: &str, v: &str| {
            serde_json::json!({"id": id, "version": v, "build": "b1", "label": "Chrome 158", "platform": plat.manifest_key(), "exeRelPath": rel, "installedAt": 0})
        };
        let ix = serde_json::json!({"kernels": [row("158.0.1.1-b1", "158.0.1.1"), row("158.0.2.2-b1", "158.0.2.2")], "selection": {"active": "158.0.1.1-b1"}});
        std::fs::write(data.path().join("kernels/installed.json"), serde_json::to_vec(&ix).unwrap()).unwrap();
        assert_eq!(kernel_manager::active_exe(data.path()), Some(data.path().join("kernels/158.0.1.1-b1").join(rel)));
    }

    #[test]
    fn a_failed_check_is_retried_soon_with_growing_waits() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let mut t = UpdateTimer::new(t0);
        let first = t0 + Duration::from_secs(30);
        assert!(t.due(first));
        t.record(first, false);
        // Offline at first run: not a day without an engine.
        assert!(!t.due(first + Duration::from_secs(4 * 60)));
        assert!(t.due(first + Duration::from_secs(5 * 60)));
        let second = first + Duration::from_secs(5 * 60);
        t.record(second, false);
        assert!(!t.due(second + Duration::from_secs(9 * 60)));
        assert!(t.due(second + Duration::from_secs(10 * 60)));
        assert_eq!(retry_delay(1), Duration::from_secs(5 * 60));
        assert_eq!(retry_delay(2), Duration::from_secs(10 * 60));
        assert_eq!(retry_delay(30), RETRY_MAX);
        // A success goes back to the daily rhythm.
        let ok = second + Duration::from_secs(10 * 60);
        t.record(ok, true);
        assert!(!t.due(ok + Duration::from_secs(23 * 3600)));
        assert!(t.due(ok + Duration::from_secs(24 * 3600)));
    }

    #[test]
    fn kernels_live_in_the_local_data_dir() {
        let local = Some(PathBuf::from("/local"));
        let roaming = Path::new("/roaming/Burrowser");
        assert_eq!(kernels_data_dir_from(None, local.clone(), roaming), PathBuf::from("/local/Burrowser"));
        assert_eq!(kernels_data_dir_from(Some("/dev/data".into()), local, roaming), PathBuf::from("/dev/data"));
        assert_eq!(kernels_data_dir_from(Some("".into()), None, roaming), roaming.to_path_buf());
    }

    #[test]
    fn update_checks_run_30s_after_start_then_daily() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(!check_due(t0, None, t0 + Duration::from_secs(29)));
        assert!(check_due(t0, None, t0 + Duration::from_secs(30)));
        let last = t0 + Duration::from_secs(30);
        assert!(!check_due(t0, Some(last), last + Duration::from_secs(23 * 3600)));
        assert!(check_due(t0, Some(last), last + Duration::from_secs(24 * 3600)));
        assert!(check_due(t0, Some(last), last - Duration::from_secs(60)), "clock went back");
    }
}

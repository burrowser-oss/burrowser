//! Tauri wiring for [`crate::updater::AppUpdater`]: the updater plugin as the update source, the
//! website's version gate, the background timer, the tray item, the notification, the commands
//! Settings uses, and the install when Burrowser quits or restarts for the update.

use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::kernel::{self, UpdateTimer};
use crate::settings;
use crate::shell::{CmdError, Shell};
use crate::updater::{
    self, install_kind, site_platform, AppUpdateView, AppUpdater, Busy, Found, InstallEnv, RestartRefused, SiteAnswer, SiteCheck, Signal, SourceError,
    UpdateSource, UpdaterOptions, CHECK_INTERVAL, EV_APP_UPDATE, FIRST_CHECK_DELAY,
};
use crate::updater::warn_out;

/// The signed-in server, read at every check: the person can switch servers while Burrowser runs.
type ServerFn = Arc<dyn Fn() -> String + Send + Sync>;

/// The Tauri updater plugin against the server's manifest (`updater::app_manifest_url`).
struct PluginSource {
    app: AppHandle,
    server: ServerFn,
    found: std::sync::Mutex<Option<Update>>,
    package: std::sync::Mutex<Option<(Update, Vec<u8>)>>,
}

fn source_error(e: tauri_plugin_updater::Error) -> SourceError {
    use tauri_plugin_updater::Error as E;
    match e {
        E::Minisign(_) | E::Base64(_) | E::SignatureUtf8(_) | E::SignedVersionMismatch { .. } | E::MissingSignedVersion => SourceError::Damaged(e.to_string()),
        E::Reqwest(_) | E::Network(_) | E::ReleaseNotFound => SourceError::Network(e.to_string()),
        other => SourceError::Other(other.to_string()),
    }
}

#[async_trait]
impl UpdateSource for PluginSource {
    async fn check(&self) -> Result<Option<Found>, SourceError> {
        let endpoint = updater::app_manifest_url(&(self.server)()).map_err(SourceError::Other)?;
        let updater = self
            .app
            .updater_builder()
            .endpoints(vec![endpoint])
            .and_then(|b| b.build())
            .map_err(source_error)?;
        let update = updater.check().await.map_err(source_error)?;
        let found = update.as_ref().map(|u| Found { version: u.version.clone(), notes: u.body.clone().filter(|b| !b.trim().is_empty()) });
        *self.found.lock().unwrap() = update;
        Ok(found)
    }

    async fn download(&self, mut progress: Box<dyn FnMut(u64, Option<u64>) + Send>) -> Result<(), SourceError> {
        let update = self.found.lock().unwrap().clone().ok_or_else(|| SourceError::Other("no update was found to download".into()))?;
        let mut received = 0u64;
        let bytes = update
            .download(
                |n, total| {
                    received += n as u64;
                    progress(received, total);
                },
                || {},
            )
            .await
            .map_err(source_error)?;
        *self.package.lock().unwrap() = Some((update, bytes));
        Ok(())
    }

    fn install(&self, restart: bool) -> Result<(), SourceError> {
        let (update, bytes) = self.package.lock().unwrap().take().ok_or_else(|| SourceError::Other("no downloaded update".into()))?;
        // Windows: the installer exits Burrowser and starts it again only for a restart
        update.restart_after_install(restart).install(bytes).map_err(source_error)
    }
}

/// `GET <signed-in server>/api/v1/app/version?platform=&version=` (the website).
struct HttpSite {
    http: reqwest::Client,
    server: ServerFn,
    platform: &'static str,
    version: String,
}

#[async_trait]
impl SiteCheck for HttpSite {
    async fn fetch(&self) -> Result<SiteAnswer, String> {
        let base = (self.server)();
        let mut url = url::Url::parse(&format!("{}/api/v1/app/version", base.trim_end_matches('/'))).map_err(|e| e.to_string())?;
        url.query_pairs_mut().append_pair("platform", self.platform).append_pair("version", &self.version);
        let res = self.http.get(url).send().await.map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status().as_u16()));
        }
        res.json::<SiteAnswer>().await.map_err(|e| e.to_string())
    }
}

/// What a restart would interrupt.
pub fn busy(shell: &Shell) -> Busy {
    Busy {
        browsers: shell.core.sessions().len(),
        agents: shell.runs.lock().unwrap().len(),
        waiting: shell.current_handoff().is_some(),
    }
}

fn on_signal(app: &AppHandle, sig: Signal) {
    match sig {
        Signal::Changed(v) => {
            if !matches!(v.status, updater::Status::Downloading { .. }) {
                eprintln!("[burrowser] app update: {:?}", v.status);
            }
            let ready = matches!(v.status, updater::Status::Ready { .. });
            let _ = app.emit(EV_APP_UPDATE, &v);
            crate::tray::set_update_item(app, ready);
        }
        Signal::Ready(version) => {
            use tauri_plugin_notification::NotificationExt;
            let shown = app
                .notification()
                .builder()
                .title(crate::i18n::tr("notify.update.title", &[("version", &version)]))
                .body(crate::i18n::tr("notify.update.body", &[]))
                .show();
            if let Err(e) = shown {
                warn_out!("could not show the update notification: {e}");
            }
        }
    }
}

/// Makes the updater (off when this build has no signing key), puts it in the app state and
/// starts the timer.
pub fn start(app: &AppHandle, shell: &Arc<Shell>) {
    let kind = install_kind(&InstallEnv::current());
    let server: ServerFn = {
        let s = shell.clone();
        Arc::new(move || s.settings.lock().unwrap().server_url.clone())
    };
    let source: Option<Arc<dyn UpdateSource>> = match updater::updater_pubkey() {
        None => {
            log::info!("app updates are off in this build (no signing key)");
            None
        }
        Some(_) => {
            log::info!("app updates: from the account server ({kind:?})");
            Some(Arc::new(PluginSource { app: app.clone(), server: server.clone(), found: Default::default(), package: Default::default() }))
        }
    };
    let site: Option<Arc<dyn SiteCheck>> = site_platform(std::env::consts::OS, std::env::consts::ARCH).map(|platform| {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .user_agent(concat!("Burrowser/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client");
        Arc::new(HttpSite { http, server: server.clone(), platform, version: app.package_info().version.to_string() }) as Arc<dyn SiteCheck>
    });
    let enabled = source.is_some();
    let up = AppUpdater::new(UpdaterOptions {
        // the version the updater plugin compares against (tauri.conf.json)
        current_version: app.package_info().version.to_string(),
        kind,
        source,
        site,
        auto_download: {
            let s = shell.clone();
            Arc::new(move || s.settings.lock().unwrap().app_auto_update)
        },
        notify: {
            let app = app.clone();
            Arc::new(move |sig| on_signal(&app, sig))
        },
        now_ms: Arc::new(|| chrono::Utc::now().timestamp_millis()),
    });
    app.manage(up.clone());
    if enabled {
        kernel::spawn_checks(UpdateTimer::with_schedule(SystemTime::now(), FIRST_CHECK_DELAY, CHECK_INTERVAL), false, move || {
            let up = up.clone();
            async move { up.check().await }
        });
    }
}

/// Burrowser is on its way out (Quit, or the restart for the update): install what was
/// downloaded. Called after the core is shut down.
pub fn install_on_exit(app: &AppHandle) {
    if let Some(up) = app.try_state::<Arc<AppUpdater>>() {
        if up.install_on_exit() {
            eprintln!("[burrowser] app update: installed the downloaded version on the way out");
        }
    }
}

fn refused(r: RestartRefused) -> CmdError {
    match r {
        RestartRefused::NotReady => CmdError::new("not_ready", crate::i18n::tr("err.update.notReady", &[])),
        RestartRefused::Confirm(text) => CmdError::new("confirm_restart", text),
    }
}

/// Tray "Restart to update": restarts when nothing would be interrupted, else brings up
/// Settings to ask first.
pub fn tray_restart(app: &AppHandle) {
    let (Some(up), Some(shell)) = (app.try_state::<Arc<AppUpdater>>(), app.try_state::<Arc<Shell>>()) else { return };
    match up.restart(false, &busy(&shell), crate::i18n::lang()) {
        Ok(()) => app.request_restart(),
        Err(RestartRefused::Confirm(_)) => {
            crate::show_main(app);
            let _ = app.emit(crate::tray::EV_NAVIGATE, serde_json::json!({ "section": "settings", "confirmRestart": true }));
        }
        Err(RestartRefused::NotReady) => {}
    }
}

type U<'a> = State<'a, Arc<AppUpdater>>;

#[tauri::command]
pub fn app_update_state(up: U<'_>) -> AppUpdateView {
    up.view()
}

/// Settings "Check for updates": the website and the manifest now; downloads when automatic
/// download is on. Failures show in the returned state, never as an error.
#[tauri::command]
pub async fn app_update_check(up: U<'_>) -> Result<AppUpdateView, CmdError> {
    let up = up.inner().clone();
    up.check().await;
    Ok(up.view())
}

/// "Download update" with automatic download off, or "Try again" after a failed download.
#[tauri::command]
pub async fn app_update_download(up: U<'_>) -> Result<AppUpdateView, CmdError> {
    let up = up.inner().clone();
    up.download().await;
    Ok(up.view())
}

/// "Restart to update". Refused with `confirm_restart` (and the question to ask) while browsers
/// are open or agents work, unless `confirmed`.
#[tauri::command]
pub fn app_update_restart(app: AppHandle, up: U<'_>, shell: State<'_, Arc<Shell>>, confirmed: bool) -> Result<(), CmdError> {
    up.restart(confirmed, &busy(&shell), crate::i18n::lang()).map_err(refused)?;
    app.request_restart();
    Ok(())
}

/// "Update Burrowser automatically". Turning it on downloads an update that is waiting.
#[tauri::command]
pub fn app_update_set_auto(up: U<'_>, shell: State<'_, Arc<Shell>>, enabled: bool) -> Result<AppUpdateView, CmdError> {
    {
        let mut s = shell.settings.lock().unwrap();
        s.app_auto_update = enabled;
        settings::save(&shell.data_dir, &s).map_err(|e| CmdError::new("io", e.to_string()))?;
    }
    let up = up.inner().clone();
    up.changed();
    if enabled {
        let u = up.clone();
        tauri::async_runtime::spawn(async move { u.download().await });
    }
    Ok(up.view())
}

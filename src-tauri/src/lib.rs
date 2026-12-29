//! Burrowser desktop shell (Tauri v2): tray, main window, handoff toast, deep link sign-in,
//! keychain-held API key, commands and events for the UI.

pub mod account;
pub mod approvals;
pub mod app_update;
pub mod chat;
pub mod commands;
pub mod copy;
pub mod downloads;
pub mod handback;
pub mod i18n;
pub mod core_api;
pub mod fake_core;
#[cfg(debug_assertions)]
mod devcheck;
pub mod kernel;
pub mod kernel_ui;
pub mod live;
pub mod unavailable;
pub mod real_core;
pub mod secrets;
pub mod browsers;
pub mod settings;
pub mod shell;
pub mod signin_gate;
pub mod state;
pub mod token;
pub mod toast;
pub mod port;
pub mod tray;
pub mod updater;
mod schedule;
mod tasks;
mod projects;
mod task_outcome;
mod task_copy;
mod task_runner;

use crate::account::{AccountClient, AccountState, EngineTokenCache};
use crate::core_api::{CoreEvent, HandoffNotice, Notifier, SharedCore};
use crate::fake_core::FakeCore;
use crate::shell::{signin_key_from_url, Shell, EV_SIGNIN_CONFIRM, EV_SIGNIN_ERROR};
use crate::signin_gate::{Prompt, SignInGate};
use burrowser_agents::mcp_config::MCP_PORT;
use burrowser_core::engine::kernel_manager::KernelManager;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// The plan is checked with the server again when the main window comes forward, at most this often.
const PLAN_CHECK_ON_FOCUS: std::time::Duration = std::time::Duration::from_secs(10);
/// And in the background.
const PLAN_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(15 * 60);

macro_rules! say {
    ($($t:tt)*) => { eprintln!("[burrowser] {}", format!($($t)*)) };
}

/// The core calls this when a handoff reaches the front of the queue.
struct ShellNotifier(AppHandle);

impl Notifier for ShellNotifier {
    fn notify(&self, n: HandoffNotice) {
        let app = self.0.clone();
        say!("handoff needs the person: {:?} on {}", n.kind, n.host);
        let _ = self.0.run_on_main_thread(move || {
            if let Some(shell) = app.try_state::<Arc<Shell>>() {
                shell.broadcast();
                toast::show(&app, &shell);
            }
        });
    }
}

/// The sign-in prompt started, ended or changed kind. An agent waiting gets the toast (like a
/// handoff); the person waiting gets the main window, where the sheet is.
fn on_sign_in_prompt(app: &AppHandle, prompt: Option<Prompt>) {
    say!("sign-in prompt: {prompt:?}");
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(shell) = app2.try_state::<Arc<Shell>>() else { return };
        shell.broadcast();
        match prompt {
            Some(Prompt::Agent) => {
                toast::show(&app2, &shell);
                // the person's own Open waits too: bring up the window with the sheet
                if shell.signin.person_waiting() {
                    show_main(&app2);
                }
            }
            Some(Prompt::Person) => {
                // an agent that waited may have gone: its toast has nothing left to show
                if shell.current_handoff().is_none() {
                    toast::hide(&app2);
                }
                show_main(&app2);
            }
            None => {
                if shell.current_handoff().is_none() {
                    toast::hide(&app2);
                }
            }
        }
    });
}

pub fn show_main(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    let win = match app.get_webview_window("main") {
        Some(w) => w,
        None => match build_main(app) {
            Ok(w) => w,
            Err(e) => {
                say!("main window failed: {e}");
                return;
            }
        },
    };
    if let Some(shell) = app.try_state::<Arc<Shell>>() {
        shell.live.set_visible(true);
    }
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
}

fn build_main(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    // debug builds only: BURROWSER_DEV_SCREEN=browsers (etc.) opens that screen first
    #[cfg(debug_assertions)]
    let page = match std::env::var("BURROWSER_DEV_SCREEN") {
        Ok(s) if s.chars().all(|c| c.is_ascii_lowercase()) => format!("index.html#{s}"),
        _ => "index.html".to_string(),
    };
    #[cfg(not(debug_assertions))]
    let page = "index.html".to_string();
    let b = WebviewWindowBuilder::new(app, "main", WebviewUrl::App(page.into()))
        .title("Burrowser")
        .inner_size(1200.0, 780.0)
        .min_inner_size(860.0, 580.0)
        .visible(false);
    #[cfg(target_os = "macos")]
    let b = b.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    let w = b.build()?;
    let app2 = app.clone();
    w.on_window_event(move |e| {
        // shown again some other way (Dock): live views may start
        if let WindowEvent::Focused(true) = e {
            if let Some(shell) = app2.try_state::<Arc<Shell>>() {
                shell.live.set_visible(true);
                // back from the website, maybe with a new plan
                let shell = shell.inner().clone();
                tauri::async_runtime::spawn(async move { shell.check_plan(PLAN_CHECK_ON_FOCUS).await });
            }
        }
        // Closing the window tucks Burrowser back into the tray; Quit lives in the tray menu.
        if let WindowEvent::CloseRequested { api, .. } = e {
            api.prevent_close();
            if let Some(w) = app2.get_webview_window("main") {
                let _ = w.hide();
            }
            // Nobody sees the chat panel now.
            if let Some(shell) = app2.try_state::<Arc<Shell>>() {
                shell.live.set_visible(false);
            }
            #[cfg(target_os = "macos")]
            let _ = app2.set_activation_policy(tauri::ActivationPolicy::Accessory);
        }
    });
    Ok(w)
}

/// Tray Quit. The core is shut down in `RunEvent::Exit` (see [`shutdown_core`]), the one path
/// that Cmd+Q, Dock Quit and logout also take.
pub fn quit(app: &AppHandle) {
    app.exit(0);
}

static CORE_SHUT_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Stops every chat run and closes every browser the core started, at most once. Both happen
/// together: the runs get up to 3 s (Hermes confirms a cancel in about 1 s) and whatever agent
/// process is left is then killed outright; the core gets up to 5 s. Called from
/// `RunEvent::Exit` (every way of quitting) and before `engine_retry` restarts the app.
pub fn shutdown_core(app: &AppHandle) {
    if CORE_SHUT_DOWN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let Some(shell) = app.try_state::<Arc<Shell>>() else {
        burrowser_agents::run::kill_all_runs();
        return;
    };
    let shell = shell.inner().clone();
    // no queued task may start while the runs are being stopped
    if let Some(r) = shell.runner.get() {
        r.shutdown();
    }
    // no run is left waiting on a card nobody will answer
    let going: Vec<String> = shell.runs.lock().unwrap().keys().cloned().collect();
    for id in going {
        shell.approvals.deny_run(&id, "closed");
    }
    shell.approvals.deny_all("closed");
    let core = shell.core.clone();
    let (stopped, done) = tauri::async_runtime::block_on(async move {
        tokio::join!(
            chat::stop_all(&shell, std::time::Duration::from_secs(3)),
            tokio::time::timeout(std::time::Duration::from_secs(5), core.shutdown())
        )
    });
    if !stopped {
        log::warn!("chat runs did not stop within 3 s; killing them");
    }
    // the app exits with process::exit, so run tasks never get to clean up after this
    burrowser_agents::run::kill_all_runs();
    match done {
        Ok(()) => say!("core shut down"),
        Err(_) => log::warn!("core shutdown took longer than 5 s; exiting anyway"),
    }
}

/// A sign-in link is checked with the server first; nothing is stored until the person
/// confirms "Sign in as <email>?" in the main window.
fn handle_urls(app: &AppHandle, urls: Vec<String>) {
    for u in urls {
        let Some(key) = signin_key_from_url(&u) else { continue };
        say!("sign-in link received");
        show_main(app);
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let Some(shell) = app.try_state::<Arc<Shell>>() else { return };
            match shell.verify_link(&key).await {
                Ok(account) => {
                    let _ = app.emit(EV_SIGNIN_CONFIRM, &account);
                }
                Err(e) => {
                    let _ = app.emit(EV_SIGNIN_ERROR, &e);
                }
            }
        });
    }
}

/// Opens a link in the person's browser: https, or http on this computer only.
#[tauri::command]
fn open_external(app: AppHandle, url: String) -> Result<(), shell::CmdError> {
    use tauri_plugin_opener::OpenerExt;
    let u = settings::external_url(&url).map_err(|m| shell::CmdError::new("invalid_params", m))?;
    app.opener().open_url(u.as_str(), None::<&str>).map_err(|e| shell::CmdError::new("open", e.to_string()))
}

#[tauri::command]
fn autostart_get(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
fn autostart_set(app: AppHandle, enabled: bool) -> Result<bool, shell::CmdError> {
    use tauri_plugin_autostart::ManagerExt;
    let m = app.autolaunch();
    let r = if enabled { m.enable() } else { m.disable() };
    r.map_err(|e| shell::CmdError::new("autostart", e.to_string()))?;
    Ok(m.is_enabled().unwrap_or(enabled))
}

/// The device library is asked on the server the person is signed in to, with their API key
/// (both read when a profile is made, so a sign-in or a server change applies at once).
fn device_account(data_dir: &std::path::Path) -> burrowser_core::engine::devices::AccountProvider {
    let dir = data_dir.to_path_buf();
    Arc::new(move || {
        let key = secrets::load_key()?;
        Some(burrowser_core::engine::devices::LibraryAccount { server: settings::load(&dir).server_url, key })
    })
}

/// Starts the real core, or returns an [`unavailable::UnavailableCore`] that carries the reason.
/// With managed engines the core starts even before one is installed (opens then fail with
/// `kernel_not_found` until the first download finishes); the manager is returned for the
/// update timer.
#[allow(clippy::too_many_arguments)]
fn start_engine(
    data_dir: &std::path::Path,
    kernels_dir: &std::path::Path,
    mcp_token: &str,
    license: &Arc<EngineTokenCache>,
    gate: &Arc<SignInGate>,
    notifier: &Arc<dyn Notifier>,
    approvals: &Arc<approvals::Approvals>,
    download_dirs: &Arc<downloads::DownloadDirs>,
) -> (SharedCore, Option<Arc<KernelManager>>) {
    let port = port::pick_port(data_dir);
    let unavailable = |reason: String| -> (SharedCore, Option<Arc<KernelManager>>) {
        log::error!("engine core not started: {reason}");
        (Arc::new(unavailable::UnavailableCore::new(reason, port)), None)
    };
    let (kernel_path, kernel_source) = kernel::choose(kernels_dir);
    say!(
        "engine path ({}): {}",
        kernel_source.as_str(),
        kernel_path.as_deref().map(|p| p.display().to_string()).unwrap_or_else(|| "none installed yet".into())
    );
    let dist = match burrowser_core::dist::DistConfig::from_env() {
        Ok(dist) => {
            say!("download base: {}", dist.base());
            dist
        }
        Err(e) => {
            say!("download base is invalid: {e}");
            if kernel_source == kernel::KernelSource::Managed {
                return unavailable(i18n::tr("err.engine.reason.badDist", &[("detail", &e.to_string())]));
            }
            burrowser_core::dist::DistConfig::from_env_value(None).expect("the default download base is valid")
        }
    };
    let (kernel_path, kernels) = match kernel_source {
        kernel::KernelSource::Managed => match burrowser_core::engine::kernels::KernelStore::new(kernels_dir, dist) {
            Ok(store) => (None, Some(KernelManager::new(store))),
            Err(e) => return unavailable(e.to_string()),
        },
        _ => match kernel_path {
            Some(p) if p.is_file() => (Some(p), None),
            p => {
                let at = p.map(|p| p.display().to_string()).unwrap_or_default();
                return unavailable(i18n::tr("err.engine.reason.notFoundAt", &[("path", &at)]));
            }
        },
    };
    let lic: Arc<dyn core_api::LicenseProvider> = Arc::new(shell::ShellLicense(license.clone(), gate.clone()));
    let started = tauri::async_runtime::block_on(real_core::RealCore::start(real_core::StartOptions {
        mcp_token: mcp_token.to_string(),
        mcp_port: port,
        kernel_path,
        kernels: kernels.clone(),
        kernel_source,
        license: lic,
        notifier: notifier.clone(),
        secrets: Arc::new(secrets::KeychainSecrets),
        device_account: Some(device_account(data_dir)),
        approvals: approvals.clone(),
        download_dir: Some(download_dirs.resolver()),
    }));
    match started {
        Ok(r) => (Arc::new(r), kernels),
        Err(e) => {
            let reason = unavailable::reason_for(i18n::lang(), &e, port);
            log::error!("engine core not started: {e}");
            say!("engine core not started: {reason}");
            (Arc::new(unavailable::UnavailableCore::new(reason, port)), None)
        }
    }
}

/// Tries the engine again by restarting Burrowser (the core is fixed for the app's lifetime).
/// Only when the engine did not start; otherwise a restart would close running browsers.
#[tauri::command]
fn engine_retry(app: AppHandle) -> Result<(), shell::CmdError> {
    let down = app.try_state::<Arc<Shell>>().is_some_and(|s| s.core.start_error().is_some());
    if !down {
        return Err(shell::CmdError::new("engine_running", i18n::tr("err.engine.alreadyRunning", &[])));
    }
    shutdown_core(&app);
    app.restart();
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    // Warm the login-shell PATH cache off the main thread: the first probe of `$SHELL -ilc`
    // can take up to 3 s, which the first chat send or Agents page open would otherwise pay.
    std::thread::spawn(|| {
        let _ = burrowser_agents::detect::HostEnv::from_process(dirs::home_dir().unwrap_or_default());
    });
    let data_dir = token::data_dir();
    let mcp_token = token::load_or_create_token(&data_dir)?;
    // a refused stored server drops the old key and saves the reset before anything runs;
    // `restore` then leaves the person signed out (sign-in is asked for when a browser starts)
    let settings = settings::load_with(&data_dir, secrets::clear_key);
    i18n::set_lang(i18n::resolve(&settings.language, i18n::system_locale().as_deref()));
    let license = Arc::new(EngineTokenCache::system(std::env::var("FP_LICENSE").ok()));
    let notifier: Arc<dyn Notifier> = Arc::new(ShellNotifier(handle.clone()));
    // made before the core (its MCP server asks it), connected to the shell once that exists
    let approvals = Arc::new(approvals::Approvals::new());
    // the same for where browsers save downloads (the projects live in the shell)
    let download_dirs = Arc::new(downloads::DownloadDirs::default());
    // signed in means the license can be fetched (or FP_LICENSE is set)
    let gate = Arc::new(SignInGate::with_check({
        let license = license.clone();
        Arc::new(move || license.source() != "none")
    }));

    // The real core is the default. BURROWSER_CORE=fake runs the simulated preview core
    // (screenshots, UI work) and is never a fallback: when the real core cannot start, the
    // window opens into an error state that says why (UnavailableCore).
    let mut kernels: Option<Arc<KernelManager>> = None;
    let (core, fake): (SharedCore, Option<Arc<FakeCore>>) = if std::env::var("BURROWSER_CORE").as_deref() == Ok("fake") {
        let fake = Arc::new(FakeCore::with_secrets(
            Some(data_dir.join("preview-identities.json")),
            MCP_PORT,
            notifier.clone(),
            Arc::new(secrets::KeychainSecrets),
        ));
        if std::env::var("BURROWSER_PREVIEW_DEMO").as_deref() == Ok("1") {
            fake.seed_demo();
        }
        (fake.clone(), Some(fake))
    } else {
        let (core, managed) = start_engine(&data_dir, &kernel::kernels_data_dir(), &mcp_token, &license, &gate, &notifier, &approvals, &download_dirs);
        kernels = managed;
        (core, None)
    };
    say!("engine: {} (MCP {} listening: {})", core.kind(), core.mcp_url(), core.mcp_listening());

    let projects = projects::ProjectStore::open(&data_dir, &dirs::home_dir().unwrap_or_else(std::env::temp_dir));
    let default_project = projects.default_project().id;
    let shell = Arc::new(Shell {
        app: handle.clone(),
        core: core.clone(),
        fake,
        tasks: Arc::new(tasks::TaskStore::open(&data_dir, &default_project)),
        projects,
        runner: Default::default(),
        data_dir,
        mcp_token,
        settings: Mutex::new(settings),
        account: Mutex::new(AccountState::Out),
        client: AccountClient::new(),
        license,
        signed_key: Mutex::new(None),
        plan_checked: Mutex::new(None),
        runs: Mutex::new(Default::default()),
        agents: Mutex::new(Default::default()),
        run_tokens: Mutex::new(Default::default()),
        plans: Mutex::new(Default::default()),
        pending_link: Mutex::new(None),
        crashed: Mutex::new(Default::default()),
        handoffs: Mutex::new(Default::default()),
        signin: gate.clone(),
        run_keys: Mutex::new(Default::default()),
        run_projects: Mutex::new(Default::default()),
        live: Default::default(),
        kernels: kernels.clone(),
        kernel_activity: Default::default(),
        approvals: approvals.clone(),
    });
    approvals.set_host(Arc::new(approvals::ShellHost(Arc::downgrade(&shell))));
    download_dirs.set_shell(Arc::downgrade(&shell));
    app.manage(shell.clone());
    if let Some(m) = kernels {
        // A first run has no engine: download it now instead of 30 s from now.
        let first = m.active().is_none();
        let s = shell.clone();
        kernel::spawn_update_checks(first, move || {
            let (s, m) = (s.clone(), m.clone());
            async move { kernel_ui::run_check(&s, &m, false).await.is_ok() }
        });
    }
    gate.set_on_change(Arc::new({
        let app = handle.clone();
        move |prompt| on_sign_in_prompt(&app, prompt)
    }));

    tray::create(&handle)?;
    say!("tray ready");
    app_update::start(&handle, &shell);
    show_main(&handle);
    say!("main window created");
    #[cfg(debug_assertions)]
    devcheck::maybe_start(shell.clone());

    // core events -> UI and tray
    let mut rx = core.subscribe();
    let s2 = shell.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let ev = match rx.recv().await {
                Ok(ev) => ev,
                // missed events: the state is rebuilt from the core, so a resync is enough
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    log::warn!("core events lagged by {n}; resyncing");
                    s2.broadcast();
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            s2.track_handoff(&ev);
            downloads::on_core_event(&s2, &ev);
            if let Some(r) = s2.runner.get() {
                r.on_core_event(&ev);
            }
            if let CoreEvent::SyncChanged { identity } = &ev {
                let _ = s2.app.emit(shell::EV_SYNC, serde_json::json!({ "id": identity }));
            }
            if let CoreEvent::SessionClosed { identity, crashed: true, .. } = &ev {
                s2.crashed.lock().unwrap().insert(identity.clone());
            }
            if matches!(ev, CoreEvent::HandoffEnded { .. } | CoreEvent::Resync) && s2.current_handoff().is_none() {
                toast::hide(&s2.app);
            }
            s2.broadcast();
        }
    });
    let s3 = shell.clone();
    tauri::async_runtime::spawn(async move {
        s3.restore().await;
        say!("account: {}", match s3.account_state() { AccountState::Out => "signed out", AccountState::In { offline: true, .. } => "signed in (offline)", _ => "signed in" });
        // tasks start only once the account is known, so a catch-up run at login does not ask
        // for a sign-in that restore was about to provide
        if !CORE_SHUT_DOWN.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = s3.runner.set(task_runner::TaskRunner::spawn(s3.clone()));
        }
    });
    // a plan bought while only agents use the app, with its window closed
    let s4 = Arc::downgrade(&shell);
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(PLAN_CHECK_EVERY).await;
            let Some(shell) = s4.upgrade() else { return };
            shell.check_plan(PLAN_CHECK_EVERY / 2).await;
        }
    });

    #[cfg(desktop)]
    {
        use tauri_plugin_deep_link::DeepLinkExt;
        #[cfg(any(windows, target_os = "linux"))]
        let _ = app.deep_link().register_all();
        let h = handle.clone();
        app.deep_link().on_open_url(move |event| {
            handle_urls(&h, event.urls().iter().map(|u| u.to_string()).collect());
        });
        if let Ok(Some(urls)) = app.deep_link().get_current() {
            handle_urls(&handle, urls.iter().map(|u| u.to_string()).collect());
        }
    }
    Ok(())
}

pub use burrowser_agents::writers::BRIDGE_ARG;

/// Serves MCP on stdin and stdout by passing it to the running app: no window, no tray.
pub fn run_bridge() {
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() else { return };
    let url = || format!("http://127.0.0.1:{}/mcp", port::read_port(&token::data_dir()));
    // an agent may start together with the computer, before Burrowser is up
    let wait = std::time::Duration::from_secs(20);
    let read_token = || token::read_token(&token::data_dir());
    rt.block_on(burrowser_core::bridge::run(url, read_token, wait, tokio::io::BufReader::new(tokio::io::stdin()), tokio::io::stdout()));
    // a read on stdin cannot be cancelled
    rt.shutdown_background();
}

pub fn run() {
    let builder = tauri::Builder::default()
        // must be first: a second launch (or a deep link on Windows/Linux) lands here
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            handle_urls(app, argv.into_iter().filter(|a| a.starts_with("burrowser://")).collect());
            show_main(app);
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_process::init());
    // Only a build with the signing key has an updater; the manifest address is set per check
    // from the download base (see app_update).
    let builder = match updater::updater_pubkey() {
        Some(key) => builder.plugin(tauri_plugin_updater::Builder::new().pubkey(key).build()),
        None => builder,
    };
    builder
        .setup(setup)
        .invoke_handler(tauri::generate_handler![
            commands::app_state,
            engine_retry,
            commands::projects_list,
            commands::projects_add,
            commands::projects_create,
            commands::projects_rename,
            commands::projects_relocate,
            commands::projects_remove,
            commands::projects_reveal,
            commands::projects_reveal_path,
            commands::account_get,
            commands::account_sign_in,
            commands::account_sign_out,
            commands::settings_set_server,
            commands::i18n_get,
            commands::i18n_set,
            commands::onboarding_done,
            commands::identities_list,
            commands::identities_create,
            commands::identities_import,
            commands::identities_device_choices,
            commands::identity_export,
            commands::sync_status,
            commands::sync_enable,
            commands::sync_disable,
            commands::sync_now,
            commands::sync_resolve,
            commands::cloud_profiles,
            commands::cloud_add,
            commands::cloud_remove,
            commands::identities_rename,
            commands::identities_delete,
            commands::identity_set_groups,
            commands::agents_detect,
            commands::agents_plan,
            commands::agents_plan_reveal,
            commands::agents_connect,
            commands::account_link_confirm,
            commands::signin_dismiss,
            commands::mcp_config_reveal,
            commands::mcp_config_copy,
            commands::chat_send,
            commands::chat_stop,
            commands::approval_answer,
            commands::tasks_list,
            commands::tasks_create,
            commands::tasks_update,
            commands::tasks_delete,
            commands::tasks_run_now,
            commands::tasks_continue,
            commands::tasks_decline,
            commands::tasks_stop,
            commands::tasks_runs,
            commands::handoff_open,
            commands::handoff_done,
            commands::toast_later,
            commands::show_main_window,
            commands::mcp_config,
            commands::browsers_list,
            commands::browser_open,
            commands::browser_show,
            commands::browser_tuck,
            commands::browser_close,
            commands::browser_thumbnail,
            commands::live_view_start,
            commands::live_view_stop,
            commands::live_view_stop_all,
            commands::identity_detail,
            commands::identity_set_proxy,
            commands::identity_test_proxy,
            commands::identity_set_start_url,
            commands::identity_clear_data,
            commands::identity_new_fingerprint,
            commands::kernel_status,
            commands::kernel_catalog,
            commands::kernel_install,
            commands::kernel_remove,
            commands::kernel_use,
            commands::kernel_check_updates,
            commands::kernel_set_auto_update,
            app_update::app_update_state,
            app_update::app_update_check,
            app_update::app_update_download,
            app_update::app_update_restart,
            app_update::app_update_set_auto,
            open_external,
            autostart_get,
            autostart_set,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Burrowser")
        .run(|app, event| match event {
            // Closing the last window keeps Burrowser in the tray.
            RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
            // Every way of quitting ends here (tray Quit, Cmd+Q, Dock Quit, logout): close the
            // browsers so no kernel outlives Burrowser. Then a downloaded update installs (and
            // starts again only when "Restart to update" asked for it).
            RunEvent::Exit => {
                shutdown_core(app);
                app_update::install_on_exit(app);
            }
            _ => {}
        });
}

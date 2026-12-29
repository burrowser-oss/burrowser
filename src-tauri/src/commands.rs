//! Commands the UI calls through `invoke`.

use crate::account::AccountState;
use crate::chat;
use crate::i18n::tr;
use crate::live::{self, LiveMessage};
use crate::schedule::{self, Schedule, EVERY_HOURS_ALLOWED};
use crate::settings;
use crate::task_runner::TaskRunner;
use crate::tasks::{RunOutcome, RunRecord, RunTrigger, Task, MAX_RUNS_KEPT};
use crate::shell::{AppSnapshot, CmdError, Shell};
use crate::browsers::{detail_view, jpeg_data_url, resolve_proxy_reading, IdentityDetailView, NewProfileInput, ProxyInput};
use crate::core_api::{CloudProfile, Device, KernelStatus, ProxyTestResult, SyncChoice, SyncStatus};
use crate::kernel_ui::{self, KernelCatalogView};
use crate::state::{BrowserView, IdentityView};
use burrowser_agents::detect::{detect, points_elsewhere, resolve_config_path, version_of, HostEnv, Probe, RealProbe};
use burrowser_agents::writers::{apply, plan, RealRunner};
use burrowser_agents::{AgentId, AgentInfo, ConnectPlan};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, State};

type Res<T> = Result<T, CmdError>;
type S<'a> = State<'a, Arc<Shell>>;

#[tauri::command]
pub fn app_state(shell: S<'_>) -> AppSnapshot {
    shell.snapshot()
}

#[tauri::command]
pub fn account_get(shell: S<'_>) -> AccountState {
    shell.account_state()
}

#[tauri::command]
pub async fn account_sign_in(shell: S<'_>, key: String) -> Res<AccountState> {
    shell.sign_in(&key).await
}

#[tauri::command]
pub async fn account_sign_out(shell: S<'_>) -> Res<AccountState> {
    Ok(shell.sign_out().await)
}

/// Changing the server signs the person out (the key belongs to the old server).
#[tauri::command]
pub async fn settings_set_server(shell: S<'_>, url: String) -> Res<AppSnapshot> {
    shell.change_server(&url).await?;
    shell.broadcast();
    Ok(shell.snapshot())
}

#[tauri::command]
pub fn i18n_get(shell: S<'_>) -> crate::i18n::I18nState {
    let setting = shell.settings.lock().unwrap().language.clone();
    crate::i18n::state_for(&setting)
}

#[tauri::command]
pub fn i18n_set(shell: S<'_>, setting: String) -> Res<crate::i18n::I18nState> {
    let setting = if crate::i18n::LANGS.contains(&setting.as_str()) { setting } else { "system".to_string() };
    save_language(&shell.data_dir, &shell.settings, &setting)?;
    crate::i18n::set_lang(crate::i18n::resolve(&setting, crate::i18n::system_locale().as_deref()));
    shell.language_changed();
    Ok(crate::i18n::state_for(&setting))
}

/// Saves the language setting; the settings in memory change only once the file is written.
fn save_language(dir: &std::path::Path, settings: &std::sync::Mutex<settings::Settings>, setting: &str) -> Res<()> {
    let mut s = settings.lock().unwrap();
    let next = settings::Settings { language: setting.to_string(), ..s.clone() };
    settings::save(dir, &next).map_err(|e| CmdError::new("io", e.to_string()))?;
    *s = next;
    Ok(())
}

/// The answer to "Sign in as <email>?" after a sign-in link.
#[tauri::command]
pub async fn account_link_confirm(shell: S<'_>, accept: bool) -> Res<AccountState> {
    shell.confirm_link(accept).await
}

/// The person closed the sign-in sheet that came up because a browser was about to start:
/// whatever waited for it (an Open, an agent's open_profile) fails.
#[tauri::command]
pub fn signin_dismiss(shell: S<'_>) {
    shell.signin.dismiss();
    shell.broadcast();
}

#[tauri::command]
pub fn onboarding_done(shell: S<'_>) -> Res<()> {
    let mut s = shell.settings.lock().unwrap();
    s.onboarded = true;
    settings::save(&shell.data_dir, &s).map_err(|e| CmdError::new("io", e.to_string()))
}

#[tauri::command]
pub fn identities_list(shell: S<'_>) -> Res<Vec<IdentityView>> {
    shell.identities()
}

/// Creates a profile with its settings in one step; nothing is created when any is refused.
/// Async so the keychain write for a proxy password never runs on the main thread.
#[tauri::command]
pub async fn identities_create(shell: S<'_>, profile: NewProfileInput) -> Res<Vec<IdentityView>> {
    shell.core.create_identity(profile.into()).await?;
    shell.broadcast();
    shell.identities()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportFailure {
    pub file: String,
    pub message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub imported: Vec<IdentityView>,
    pub failed: Vec<ImportFailure>,
    pub identities: Vec<IdentityView>,
}

/// Imports each file in turn; a refused file is reported and the others still go on.
pub async fn import_files(core: &dyn crate::core_api::CoreApi, paths: &[String]) -> (Vec<crate::core_api::IdentityInfo>, Vec<ImportFailure>) {
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for p in paths {
        let path = Path::new(p);
        match core.import_identity(path).await {
            Ok(i) => done.push(i),
            Err(e) => {
                let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
                failed.push(ImportFailure { file, message: e.message });
            }
        }
    }
    (done, failed)
}

/// Async: unpacking the browser data and the keychain write must not run on the main thread.
#[tauri::command]
pub async fn identities_import(shell: S<'_>, paths: Vec<String>) -> Res<ImportReport> {
    let (done, failed) = import_files(shell.core.as_ref(), &paths).await;
    shell.broadcast();
    let identities = shell.identities()?;
    let imported = identities.iter().filter(|v| done.iter().any(|d| d.id == v.id)).cloned().collect();
    Ok(ImportReport { imported, failed, identities })
}

#[tauri::command]
pub async fn identity_export(shell: S<'_>, id: String, path: String) -> Res<()> {
    Ok(shell.core.export_identity(&id, Path::new(&path)).await?)
}

#[tauri::command]
pub fn sync_status(shell: S<'_>, id: String) -> SyncStatus {
    shell.core.sync_status(&id)
}

#[tauri::command]
pub async fn sync_enable(shell: S<'_>, id: String) -> Res<SyncStatus> {
    shell.core.sync_enable(&id).await?;
    Ok(shell.core.sync_status(&id))
}

#[tauri::command]
pub async fn sync_disable(shell: S<'_>, id: String) -> Res<SyncStatus> {
    shell.core.sync_disable(&id).await?;
    Ok(shell.core.sync_status(&id))
}

#[tauri::command]
pub async fn sync_now(shell: S<'_>, id: String) -> Res<SyncStatus> {
    shell.core.sync_now(&id).await?;
    Ok(shell.core.sync_status(&id))
}

/// Ends a conflict: the chosen copy replaces the other one.
#[tauri::command]
pub async fn sync_resolve(shell: S<'_>, id: String, keep: SyncChoice) -> Res<SyncStatus> {
    shell.core.sync_resolve(&id, keep).await?;
    Ok(shell.core.sync_status(&id))
}

#[tauri::command]
pub async fn cloud_profiles(shell: S<'_>) -> Res<Vec<CloudProfile>> {
    Ok(shell.core.cloud_profiles().await?)
}

/// Puts a profile synced from another computer on this one.
#[tauri::command]
pub async fn cloud_add(shell: S<'_>, sync_id: String) -> Res<Vec<IdentityView>> {
    shell.core.cloud_add(&sync_id).await?;
    shell.broadcast();
    shell.identities()
}

#[tauri::command]
pub async fn cloud_remove(shell: S<'_>, sync_id: String) -> Res<()> {
    Ok(shell.core.cloud_remove(&sync_id).await?)
}

#[tauri::command]
pub fn identities_rename(shell: S<'_>, id: String, name: String) -> Res<Vec<IdentityView>> {
    shell.core.rename_identity(&id, &name)?;
    shell.broadcast();
    shell.identities()
}

/// Async so the keychain calls that follow a delete never run on the main thread.
#[tauri::command]
pub async fn identities_delete(shell: S<'_>, id: String, cloud_copy: bool) -> Res<Vec<IdentityView>> {
    if cloud_copy {
        shell.core.delete_identity_and_cloud_copy(&id).await?;
    } else {
        shell.core.delete_identity(&id)?;
    }
    let gone = id.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || crate::secrets::forget_identity(&crate::secrets::KeychainSecrets, &gone)).await;
    shell.broadcast();
    shell.identities()
}

fn host_env() -> HostEnv {
    HostEnv::from_process(dirs::home_dir().unwrap_or_default())
}

#[tauri::command]
pub async fn agents_detect(shell: S<'_>) -> Res<Vec<AgentInfo>> {
    let port = url::Url::parse(&shell.core.mcp_url()).ok().and_then(|u| u.port());
    tauri::async_runtime::spawn_blocking(move || {
        let env = host_env();
        let mut list = detect(&env, &RealProbe);
        // an entry with the port of before is not a connection: offer to connect again
        for a in list.iter_mut().filter(|a| a.connected) {
            let config = RealProbe.read(&resolve_config_path(a.id, &env, &RealProbe)).unwrap_or_default();
            a.connected = !port.is_some_and(|p| points_elsewhere(a.id, &config, p));
        }
        for a in list.iter_mut().filter(|a| a.installed) {
            if let Some(bin) = &a.bin {
                a.version = version_of(Path::new(bin));
            }
        }
        list
    })
    .await
    .map_err(|e| CmdError::new("internal", e.to_string()))
}

fn agent_info(id: AgentId) -> Res<AgentInfo> {
    detect(&host_env(), &RealProbe)
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| CmdError::new("not_found", tr("err.agent.unknown", &[])))
}

/// The connect preview, with every token masked. The full plan stays here, keyed by its id.
#[tauri::command]
pub fn agents_plan(shell: S<'_>, id: AgentId) -> Res<ConnectPlan> {
    let info = agent_info(id)?;
    let full = plan(&info, &host_env(), &RealProbe, &shell.endpoint())?;
    let masked = full.masked();
    let mut plans = shell.plans.lock().unwrap();
    plans.retain(|_, p| p.agent_id != id);
    plans.insert(full.id.clone(), full);
    Ok(masked)
}

/// "Show token" in the preview: the same plan, unmasked, on explicit request.
#[tauri::command]
pub fn agents_plan_reveal(shell: S<'_>, plan_id: String) -> Res<ConnectPlan> {
    let p = shell.plans.lock().unwrap().get(&plan_id).cloned().ok_or(burrowser_agents::AgentError::UnknownPlan)?;
    Ok(without_commands(p))
}

/// Applies the plan the person confirmed, and only that one. Files that changed since the
/// preview are refused by `apply`.
#[tauri::command]
pub async fn agents_connect(shell: S<'_>, id: AgentId, plan_id: String) -> Res<AgentInfo> {
    let p = shell.plans.lock().unwrap().remove(&plan_id).ok_or(burrowser_agents::AgentError::UnknownPlan)?;
    if p.agent_id != id {
        return Err(burrowser_agents::AgentError::UnknownPlan.into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        apply(&p, &RealRunner)?;
        agent_info(id)
    })
    .await
    .map_err(|e| CmdError::new("internal", e.to_string()))?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    run_id: String,
    /// false when the run replays the recorded demo (preview engine).
    live: bool,
}

/// Async so it runs on the Tokio runtime: adapters spawn child processes and tasks.
#[tauri::command]
pub async fn chat_send(
    shell: S<'_>,
    agent_id: AgentId,
    scope: chat::ChatScope,
    prompt: String,
    project_id: String,
    resume: Option<String>,
) -> Res<Started> {
    // one browser job at a time: a task run holds the browsers until it ends
    let running = shell.runner.get().and_then(|r| r.current()).and_then(|(id, _)| shell.tasks.get(&id));
    if let Some(task) = running {
        return Err(task_running(&task.name));
    }
    let (run_id, live) = chat::start(shell.inner().clone(), agent_id, &scope, &project_id, "conversation", &prompt, resume, None, None)?;
    Ok(Started { run_id, live })
}

/// Why a chat cannot start while the task `name` runs.
fn task_running(name: &str) -> CmdError {
    CmdError::new("task_running", tr("err.chat.taskRunning", &[("name", name)]))
}

#[tauri::command]
pub fn chat_stop(shell: S<'_>, run_id: String) -> bool {
    chat::stop(&shell, &run_id)
}

/// The person answered a permission card. False when the request is no longer waiting.
#[tauri::command]
pub fn approval_answer(shell: S<'_>, request_id: String, allow: bool) -> bool {
    shell.approvals.answer(&request_id, allow)
}

/// "Open the window" on the toast or the banner; "Sign in" when an agent waits for sign-in
/// (the main window holds the sign-in sheet).
#[tauri::command]
pub fn handoff_open(app: AppHandle, shell: S<'_>) {
    if let Some(n) = shell.core.active_handoff() {
        shell.core.handoff_clicked(&n.session_id);
    } else if shell.signin.prompt().is_some() {
        crate::show_main(&app);
    }
    crate::toast::hide(&app);
    shell.broadcast();
}

/// "Hand back to agent": the person is done.
#[tauri::command]
pub fn handoff_done(app: AppHandle, shell: S<'_>) {
    shell.core.handoff_done();
    crate::toast::hide(&app);
    shell.broadcast();
    // "Handed back" comes from the HandoffEnded event, like every other way a handoff ends
    // the next queued handoff (if any) gets its own toast via the notifier
}

/// "Later" on the toast: hide it; the tray keeps the attention icon and can reopen it.
#[tauri::command]
pub fn toast_later(app: AppHandle) {
    crate::toast::hide(&app);
}

#[tauri::command]
pub fn show_main_window(app: AppHandle) {
    crate::toast::hide(&app);
    crate::show_main(&app);
}

/// Display text only: argv and undo never go to the webview, even when revealed.
fn without_commands(p: ConnectPlan) -> ConnectPlan {
    use burrowser_agents::ConnectStep;
    ConnectPlan {
        steps: p
            .steps
            .into_iter()
            .map(|s| match s {
                ConnectStep::Command { display, .. } => ConnectStep::Command { argv: vec![], display, undo: None },
                f => f,
            })
            .collect(),
        secret: String::new(),
        ..p
    }
}

/// The MCP config with the token masked, for display.
#[tauri::command]
pub fn mcp_config(shell: S<'_>) -> String {
    burrowser_agents::mask_tokens(&shell.mcp_config(), &shell.mcp_token)
}

/// "Show token" next to the MCP config.
#[tauri::command]
pub fn mcp_config_reveal(shell: S<'_>) -> String {
    shell.mcp_config()
}

/// Copies the full MCP config from Rust, so the token does not pass through the webview,
/// and reports whether the clipboard really took it.
#[tauri::command]
pub fn mcp_config_copy(app: AppHandle, shell: S<'_>) -> Res<()> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let text = shell.mcp_config();
    app.clipboard().write_text(text.clone()).map_err(|e| CmdError::new("clipboard", tr("err.clipboard.copy", &[("detail", &e.to_string())])))?;
    match app.clipboard().read_text() {
        Ok(t) if t == text => Ok(()),
        _ => Err(CmdError::new("clipboard", tr("err.clipboard.notKept", &[]))),
    }
}

// Browser management

#[tauri::command]
pub fn browsers_list(shell: S<'_>) -> Vec<BrowserView> {
    shell.browsers()
}

/// "Open browser" for an identity that is not running: the person drives it, window shown.
/// Signed out, the sign-in sheet comes up first and the open goes on once the person signs in.
#[tauri::command]
pub async fn browser_open(shell: S<'_>, identity_id: String) -> Res<Vec<BrowserView>> {
    if let Some(wait) = kernel_ui::open_wait(crate::i18n::lang(), shell.kernel_activity.current().as_ref()) {
        return Err(CmdError::new("engine_downloading", wait));
    }
    shell.signed_in_for_person().await?;
    shell.core.open_identity_for_person(&identity_id).await?;
    shell.broadcast();
    Ok(shell.browsers())
}

#[tauri::command]
pub async fn browser_show(shell: S<'_>, session_id: String) -> Res<Vec<BrowserView>> {
    shell.show_browser(&session_id).await?;
    shell.broadcast();
    Ok(shell.browsers())
}

#[tauri::command]
pub async fn browser_tuck(shell: S<'_>, session_id: String) -> Res<Vec<BrowserView>> {
    shell.core.tuck_away(&session_id).await?;
    shell.broadcast();
    Ok(shell.browsers())
}

#[tauri::command]
pub async fn browser_close(shell: S<'_>, session_id: String) -> Res<Vec<BrowserView>> {
    shell.core.close_identity(&session_id).await?;
    shell.broadcast();
    Ok(shell.browsers())
}

/// A JPEG data URL of the page. The UI asks only while the Browsers screen is visible.
#[tauri::command]
pub async fn browser_thumbnail(shell: S<'_>, session_id: String, max_width: Option<u32>) -> Res<String> {
    let bytes = shell.core.thumbnail(&session_id, max_width.unwrap_or(640).clamp(160, 1280)).await?;
    Ok(jpeg_data_url(&bytes))
}

/// Starts a live view of a browser's page for the chat panel; frames arrive on `on_frame`.
/// Returns the view's id for `live_view_stop`.
#[tauri::command]
pub async fn live_view_start(
    shell: S<'_>,
    session_id: String,
    max_width: Option<u32>,
    on_frame: tauri::ipc::Channel<LiveMessage>,
) -> Res<String> {
    let frames = shell.core.live_view(&session_id, max_width.unwrap_or(720).clamp(160, 1600)).await?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let views = shell.live.clone();
    let vid = id.clone();
    let tell = on_frame.clone();
    let task = tauri::async_runtime::spawn(async move {
        live::pump(frames, |m| on_frame.send(m).is_ok()).await;
        views.forget(&vid);
    });
    shell.live.add(id.clone(), task, Box::new(move |m| {
        let _ = tell.send(m);
    }));
    Ok(id)
}

/// Stops every live view; the UI calls it when it loads, so views of a page that reloaded do
/// not keep running.
#[tauri::command]
pub async fn live_view_stop_all(shell: S<'_>) -> Res<()> {
    shell.live.stop_all();
    Ok(())
}

/// Stops a live view (the panel was hidden, or the run has been over for a while).
#[tauri::command]
pub async fn live_view_stop(shell: S<'_>, view_id: String) -> Res<bool> {
    Ok(shell.live.stop(&view_id))
}

#[tauri::command]
pub async fn identity_detail(shell: S<'_>, id: String) -> Res<IdentityDetailView> {
    Ok(detail_view(shell.core.identity_detail(&id).await?))
}

/// Saves the proxy (applies on the next launch). The password goes to the keychain.
#[tauri::command]
pub async fn identity_set_proxy(shell: S<'_>, id: String, proxy: Option<ProxyInput>) -> Res<IdentityDetailView> {
    let proxy = proxy.map(|p| resolve_proxy_reading(p, || shell.core.proxy_password(&id))).transpose()?;
    shell.core.set_proxy(&id, proxy)?;
    Ok(detail_view(shell.core.identity_detail(&id).await?))
}

/// "Test proxy" with the form's values (not saved); an untouched password field means the
/// saved password.
#[tauri::command]
pub async fn identity_test_proxy(shell: S<'_>, id: String, proxy: ProxyInput) -> Res<ProxyTestResult> {
    let p = resolve_proxy_reading(proxy, || shell.core.proxy_password(&id))?;
    Ok(shell.core.test_proxy(p).await?)
}

/// Replaces the identity's groups (plain names; empty ones and repeats are dropped).
#[tauri::command]
pub async fn identity_set_groups(shell: S<'_>, id: String, groups: Vec<String>) -> Res<IdentityDetailView> {
    shell.core.set_groups(&id, &groups)?;
    shell.broadcast();
    Ok(detail_view(shell.core.identity_detail(&id).await?))
}

#[tauri::command]
pub async fn identity_set_start_url(shell: S<'_>, id: String, url: Option<String>) -> Res<IdentityDetailView> {
    shell.core.set_start_url(&id, url)?;
    Ok(detail_view(shell.core.identity_detail(&id).await?))
}

/// The devices the "New profile" dialog offers (Android only when the engine can present one).
#[tauri::command]
pub fn identities_device_choices(shell: S<'_>) -> Vec<Device> {
    shell.core.device_choices()
}

/// "New fingerprint": a new device-based fingerprint for the device the profile has. Sites see
/// a different device afterwards, so the UI asks first.
#[tauri::command]
pub async fn identity_new_fingerprint(shell: S<'_>, id: String) -> Res<IdentityDetailView> {
    shell.core.new_fingerprint(&id).await?;
    Ok(detail_view(shell.core.identity_detail(&id).await?))
}

#[tauri::command]
pub async fn identity_clear_data(shell: S<'_>, id: String) -> Res<IdentityDetailView> {
    shell.core.clear_browsing_data(&id).await?;
    shell.broadcast();
    Ok(detail_view(shell.core.identity_detail(&id).await?))
}

#[tauri::command]
pub fn kernel_status(shell: S<'_>) -> KernelStatus {
    shell.core.kernel_status()
}

/// Settings "Browser engine": installed versions, versions offered, the download in progress.
#[tauri::command]
pub async fn kernel_catalog(shell: S<'_>) -> Res<KernelCatalogView> {
    Ok(shell.kernel_view().await)
}

/// Downloads version `version` (an id from `kernel_catalog`) and pins it ("Use this version").
/// Progress arrives on `bw://kernel`.
#[tauri::command]
pub async fn kernel_install(shell: S<'_>, version: String) -> Res<KernelCatalogView> {
    let mgr = shell.kernel_manager()?;
    kernel_ui::install(shell.inner(), &mgr, &version).await.map_err(|e| kernel_ui::cmd_error(&e))?;
    Ok(shell.kernel_view().await)
}

/// Deletes an installed version. Refused for the one in use now and one a browser runs on.
#[tauri::command]
pub async fn kernel_remove(shell: S<'_>, version: String) -> Res<KernelCatalogView> {
    let mgr = shell.kernel_manager()?;
    tauri::async_runtime::spawn_blocking(move || mgr.remove(&version))
        .await
        .map_err(|e| CmdError::new("internal", e.to_string()))?
        .map_err(|e| kernel_ui::cmd_error(&e))?;
    Ok(shell.kernel_view().await)
}

/// Pins an installed version (used from the next browser when none is open); None unpins.
#[tauri::command]
pub async fn kernel_use(shell: S<'_>, version: Option<String>) -> Res<KernelCatalogView> {
    let mgr = shell.kernel_manager()?;
    tauri::async_runtime::spawn_blocking(move || mgr.use_version(version.as_deref()))
        .await
        .map_err(|e| CmdError::new("internal", e.to_string()))?
        .map_err(|e| kernel_ui::cmd_error(&e))?;
    Ok(shell.kernel_view().await)
}

/// Settings "Check for updates" (and "Try again" after a failed first download): asks the
/// server now and downloads what the update policy wants. Resolves when that is done.
#[tauri::command]
pub async fn kernel_check_updates(shell: S<'_>) -> Res<KernelCatalogView> {
    let mgr = shell.kernel_manager()?;
    kernel_ui::run_check(shell.inner(), &mgr, true).await.map_err(|e| kernel_ui::cmd_error(&e))?;
    Ok(shell.kernel_view().await)
}

/// "Update the engine automatically". The next check uses it.
#[tauri::command]
pub fn kernel_set_auto_update(shell: S<'_>, enabled: bool) -> Res<bool> {
    let mut s = shell.settings.lock().unwrap();
    s.kernel_auto_update = enabled;
    settings::save(&shell.data_dir, &s).map_err(|e| CmdError::new("io", e.to_string()))?;
    Ok(enabled)
}

/// What the UI sends to create or edit a task.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInput {
    name: String,
    prompt: String,
    agent_id: AgentId,
    scope: chat::ChatScope,
    schedule: Schedule,
    enabled: bool,
    notify_done: bool,
    /// Empty or missing means the default project.
    #[serde(default)]
    project_id: String,
}

/// How a task is doing, for the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    NeedsYou,
    Running,
    Waiting,
    Done,
    Failed,
    Missed,
    Stopped,
    Idle,
}

/// A task as the UI shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    #[serde(flatten)]
    task: Task,
    schedule_text: String,
    /// The schedule inside a sentence ("It runs every day at 9:00 AM.").
    schedule_when: String,
    next_due: Option<i64>,
    status: TaskStatus,
    last_run: Option<RunRecord>,
    /// The conversation run in progress, for subscribing to `bw://chat`.
    run_id: Option<String>,
}

fn starting() -> CmdError {
    CmdError::new("starting", tr("err.app.starting", &[]))
}

fn runner_of(shell: &Shell) -> Res<Arc<TaskRunner>> {
    shell.runner.get().cloned().ok_or_else(starting)
}

fn check_schedule(s: &Schedule) -> Res<()> {
    match s {
        Schedule::Weekly { days, .. } if days.is_empty() => Err(CmdError::new("invalid_params", tr("err.schedule.noDay", &[]))),
        Schedule::EveryHours { hours } if !EVERY_HOURS_ALLOWED.contains(hours) => {
            Err(CmdError::new("invalid_params", tr("err.schedule.noEvery", &[])))
        }
        _ => Ok(()),
    }
}

fn status_of(last: Option<&RunRecord>, running: bool, waiting: bool) -> TaskStatus {
    let last_status = last.map(|r| &r.outcome);
    if running {
        return TaskStatus::Running;
    }
    if matches!(last_status, Some(RunOutcome::NeedsYou { .. })) {
        return TaskStatus::NeedsYou;
    }
    if waiting {
        return TaskStatus::Waiting;
    }
    match last_status {
        None => TaskStatus::Idle,
        Some(RunOutcome::Done) => TaskStatus::Done,
        Some(RunOutcome::Failed { .. }) => TaskStatus::Failed,
        Some(RunOutcome::Missed) => TaskStatus::Missed,
        Some(RunOutcome::Stopped) => TaskStatus::Stopped,
        // a record still marked running while the runner has no such run: shown as a failure
        Some(RunOutcome::Running) => TaskStatus::Failed,
        Some(RunOutcome::NeedsYou { .. }) => TaskStatus::NeedsYou,
    }
}

fn view_of(shell: &Shell, task: Task) -> TaskView {
    let runner = shell.runner.get();
    // running from the moment the runner picks it up, also before its run id is known
    let current = runner.and_then(|r| r.current()).filter(|(t, _)| *t == task.id);
    let waiting = runner.is_some_and(|r| r.waiting(&task.id));
    let last_run = shell.tasks.last_run(&task.id);
    let next_due = if task.enabled {
        schedule::next_due(&task.schedule, chrono::Local::now()).map(|d| d.timestamp_millis())
    } else {
        None
    };
    TaskView {
        schedule_text: schedule::describe(crate::i18n::lang(), &task.schedule),
        schedule_when: schedule::describe_when(crate::i18n::lang(), &task.schedule),
        next_due,
        status: status_of(last_run.as_ref(), current.is_some(), waiting),
        last_run,
        run_id: current.and_then(|(_, run)| run),
        task,
    }
}

/// Needs you, running and waiting first, then by next due time (none last), ties by name.
fn sort_views(views: &mut [TaskView]) {
    let rank = |s: TaskStatus| match s {
        TaskStatus::NeedsYou => 0,
        TaskStatus::Running => 1,
        TaskStatus::Waiting => 2,
        _ => 3,
    };
    views.sort_by(|a, b| {
        rank(a.status)
            .cmp(&rank(b.status))
            .then_with(|| match (a.next_due, b.next_due) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.task.name.cmp(&b.task.name))
    });
}

#[tauri::command]
pub fn tasks_list(shell: S<'_>) -> Vec<TaskView> {
    let mut views: Vec<TaskView> = shell.tasks.list().into_iter().map(|t| view_of(&shell, t)).collect();
    sort_views(&mut views);
    views
}

/// `id`, or the default project's id when `id` is empty.
fn project_or_default(shell: &Shell, id: &str) -> String {
    if id.trim().is_empty() {
        shell.projects.default_project().id
    } else {
        id.to_string()
    }
}

#[tauri::command]
pub fn tasks_create(shell: S<'_>, input: TaskInput) -> Res<TaskView> {
    check_schedule(&input.schedule)?;
    let task = Task {
        id: uuid::Uuid::new_v4().simple().to_string(),
        name: input.name,
        prompt: input.prompt,
        agent: input.agent_id,
        scope: input.scope,
        schedule: input.schedule,
        enabled: input.enabled,
        notify_done: input.notify_done,
        created_at: chrono::Utc::now().timestamp_millis(),
        last_due: None,
        project_id: project_or_default(&shell, &input.project_id),
    };
    shell.tasks.upsert(task.clone())?;
    crate::task_runner::tasks_changed(&shell, &task.id);
    let stored = shell.tasks.get(&task.id).unwrap_or(task);
    Ok(view_of(&shell, stored))
}

#[tauri::command]
pub fn tasks_update(shell: S<'_>, id: String, input: TaskInput) -> Res<TaskView> {
    check_schedule(&input.schedule)?;
    let Some(old) = shell.tasks.get(&id) else {
        return Err(CmdError::new("not_found", tr("err.task.gone", &[])));
    };
    let mut task = old.clone();
    task.name = input.name;
    task.prompt = input.prompt;
    task.agent = input.agent_id;
    task.scope = input.scope;
    task.schedule = input.schedule;
    task.enabled = input.enabled;
    task.notify_done = input.notify_done;
    // an edit that names no project keeps the one the task has
    if !input.project_id.trim().is_empty() {
        task.project_id = input.project_id.clone();
    }
    crate::tasks::restart_due(&old, &mut task, chrono::Utc::now().timestamp_millis());
    shell.tasks.upsert(task)?;
    crate::task_runner::tasks_changed(&shell, &id);
    let stored = shell.tasks.get(&id).ok_or_else(|| CmdError::new("not_found", tr("err.task.gone", &[])))?;
    Ok(view_of(&shell, stored))
}

#[tauri::command]
pub fn tasks_delete(shell: S<'_>, id: String) -> Res<()> {
    if let Some(r) = shell.runner.get() {
        r.stop(&id);
    }
    let gone = shell.tasks.delete(&id);
    // the tray drops a task that needed the person
    crate::task_runner::tasks_changed(&shell, &id);
    gone
}

/// Async so it runs on the Tokio runtime: starting a run spawns the agent.
#[tauri::command]
pub async fn tasks_run_now(shell: S<'_>, id: String) -> Res<String> {
    runner_of(&shell)?.run_now(&id, RunTrigger::Manual)
}

#[tauri::command]
pub async fn tasks_continue(shell: S<'_>, id: String, record_id: String) -> Res<String> {
    runner_of(&shell)?.continue_run(&id, &record_id)
}

/// Declines the request a run stopped on; the run fails with it as the reason.
#[tauri::command]
pub fn tasks_decline(shell: S<'_>, task_id: String, record_id: String) -> Res<()> {
    runner_of(&shell)?.decline(&task_id, &record_id)
}

#[tauri::command]
pub fn tasks_stop(shell: S<'_>, id: String) -> Res<bool> {
    Ok(runner_of(&shell)?.stop(&id))
}

/// Newest first.
#[tauri::command]
pub fn tasks_runs(shell: S<'_>, id: String) -> Vec<RunRecord> {
    shell.tasks.runs(&id, MAX_RUNS_KEPT)
}

#[cfg(test)]
mod task_command_tests {
    use super::*;
    use crate::schedule::HhMm;

    fn rec(outcome: RunOutcome) -> RunRecord {
        RunRecord {
            id: "r".into(),
            task_id: "t".into(),
            trigger: RunTrigger::Manual,
            started_at: 0,
            ended_at: None,
            outcome,
            summary: None,
            agent_session: None,
            cost_usd: None,
            agent: None,
            downloads: Vec::new(),
        }
    }

    fn view(name: &str, status: TaskStatus, next_due: Option<i64>) -> TaskView {
        TaskView {
            task: Task {
                id: name.into(),
                name: name.into(),
                prompt: "p".into(),
                agent: AgentId::Claude,
                scope: chat::ChatScope::All,
                schedule: Schedule::Manual,
                enabled: true,
                notify_done: true,
                created_at: 0,
                last_due: None,
                project_id: "p".into(),
            },
            schedule_text: String::new(),
            schedule_when: String::new(),
            next_due,
            status,
            last_run: None,
            run_id: None,
        }
    }

    #[test]
    fn status_rules() {
        let needs = rec(RunOutcome::NeedsYou { kind: "login".into(), identity: "Work".into(), site: None, note: None, permission: None });
        assert_eq!(status_of(Some(&needs), false, false), TaskStatus::NeedsYou);
        assert_eq!(status_of(Some(&needs), false, true), TaskStatus::NeedsYou);
        assert_eq!(status_of(Some(&needs), true, false), TaskStatus::Running);
        assert_eq!(status_of(Some(&rec(RunOutcome::Done)), false, true), TaskStatus::Waiting);
        assert_eq!(status_of(Some(&rec(RunOutcome::Done)), false, false), TaskStatus::Done);
        assert_eq!(status_of(Some(&rec(RunOutcome::Failed { reason: "x".into() })), false, false), TaskStatus::Failed);
        assert_eq!(status_of(Some(&rec(RunOutcome::Missed)), false, false), TaskStatus::Missed);
        assert_eq!(status_of(Some(&rec(RunOutcome::Stopped)), false, false), TaskStatus::Stopped);
        assert_eq!(status_of(None, false, false), TaskStatus::Idle);
    }

    #[test]
    fn sorts_attention_first_then_due_then_name() {
        let mut v = vec![
            view("late", TaskStatus::Done, Some(300)),
            view("none", TaskStatus::Idle, None),
            view("wait", TaskStatus::Waiting, Some(50)),
            view("soon", TaskStatus::Failed, Some(100)),
            view("run", TaskStatus::Running, Some(999)),
            view("need", TaskStatus::NeedsYou, None),
            view("a-none", TaskStatus::Idle, None),
        ];
        sort_views(&mut v);
        let names: Vec<&str> = v.iter().map(|t| t.task.name.as_str()).collect();
        assert_eq!(names, ["need", "run", "wait", "soon", "late", "a-none", "none"]);
    }

    #[test]
    fn chat_is_refused_while_a_task_runs() {
        let e = task_running("Inbox check");
        assert_eq!(e.code, "task_running");
        assert_eq!(e.message, "Inbox check is running. Wait for it to finish, or stop it on the Tasks page.");
    }

    #[test]
    fn rejects_bad_schedules() {
        let at = HhMm { h: 9, m: 0 };
        assert_eq!(check_schedule(&Schedule::Weekly { days: vec![], at }).unwrap_err().message, "Pick at least one day.");
        assert_eq!(check_schedule(&Schedule::EveryHours { hours: 5 }).unwrap_err().message, "Pick how often it runs.");
        assert!(check_schedule(&Schedule::EveryHours { hours: 6 }).is_ok());
        assert!(check_schedule(&Schedule::Daily { at }).is_ok());
    }

    #[test]
    fn view_serializes_flat_camel_case() {
        let json = serde_json::to_value(view("x", TaskStatus::NeedsYou, Some(7))).unwrap();
        assert_eq!(json["status"], "needs_you");
        assert_eq!(json["nextDue"], 7);
        assert_eq!(json["name"], "x");
        assert!(json["runId"].is_null());
    }
}

// ---- projects ----

fn projects_changed(shell: &Shell) {
    use tauri::Emitter;
    let _ = shell.app.emit(crate::projects::EV_PROJECTS, ());
}

fn view_of_project(shell: &Shell, id: &str) -> Res<crate::projects::ProjectView> {
    shell
        .projects
        .list()
        .into_iter()
        .find(|v| v.project.id == id)
        .ok_or_else(|| CmdError::new("not_found", tr("err.project.gone", &[])))
}

#[tauri::command]
pub fn projects_list(shell: S<'_>) -> Vec<crate::projects::ProjectView> {
    shell.projects.list()
}

#[tauri::command]
pub fn projects_add(shell: S<'_>, path: String) -> Res<crate::projects::ProjectView> {
    let p = shell.projects.add(Path::new(&path))?;
    projects_changed(&shell);
    view_of_project(&shell, &p.id)
}

/// New projects live under the default parent folder, ~/Burrowser.
#[tauri::command]
pub fn projects_create(shell: S<'_>, name: String) -> Res<crate::projects::ProjectView> {
    let parent = dirs::home_dir()
        .ok_or_else(|| CmdError::new("io", tr("err.io.noHome", &[])))?
        .join("Burrowser");
    std::fs::create_dir_all(&parent).map_err(|e| CmdError::new("io", tr("err.io.create", &[("path", &parent.display().to_string()), ("detail", &e.to_string())])))?;
    let p = shell.projects.create(&name, &parent)?;
    projects_changed(&shell);
    view_of_project(&shell, &p.id)
}

#[tauri::command]
pub fn projects_rename(shell: S<'_>, id: String, name: String) -> Res<crate::projects::ProjectView> {
    shell.projects.rename(&id, &name)?;
    projects_changed(&shell);
    view_of_project(&shell, &id)
}

#[tauri::command]
pub fn projects_relocate(shell: S<'_>, id: String, path: String) -> Res<crate::projects::ProjectView> {
    shell.projects.relocate(&id, Path::new(&path))?;
    projects_changed(&shell);
    view_of_project(&shell, &id)
}

/// Its tasks keep running, in the default project from now on.
#[tauri::command]
pub fn projects_remove(shell: S<'_>, id: String) -> Res<()> {
    shell.projects.check_removable(&id)?;
    let moved = shell.tasks.move_project(&id, &shell.projects.default_project().id)?;
    shell.projects.remove(&id)?;
    for task_id in &moved {
        crate::task_runner::tasks_changed(&shell, task_id);
    }
    projects_changed(&shell);
    Ok(())
}

/// Shows the project folder in the file manager.
#[tauri::command]
pub fn projects_reveal(app: AppHandle, shell: S<'_>, id: String) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    let p = shell.projects.get(&id).ok_or_else(|| CmdError::new("not_found", tr("err.project.gone", &[])))?;
    app.opener().reveal_item_in_dir(&p.path).map_err(|e| CmdError::new("open", e.to_string()))
}

/// Shows a file (a download) in the file manager; only files inside a project folder.
#[tauri::command]
pub fn projects_reveal_path(app: AppHandle, shell: S<'_>, path: String) -> Res<()> {
    use tauri_plugin_opener::OpenerExt;
    let target = shell.projects.reveal_target(Path::new(&path))?;
    app.opener().reveal_item_in_dir(&target).map_err(|e| CmdError::new("open", e.to_string()))
}

#[cfg(test)]
mod language_tests {
    use super::*;

    #[test]
    fn language_changes_only_after_the_settings_are_saved() {
        let tmp = tempfile::tempdir().unwrap();
        // a file where the settings folder should be: saving fails
        let blocked = tmp.path().join("blocked");
        std::fs::write(&blocked, "").unwrap();
        let settings = std::sync::Mutex::new(settings::Settings { language: "system".into(), ..settings::load(tmp.path()) });
        let err = save_language(&blocked, &settings, "de").unwrap_err();
        assert_eq!(err.code, "io");
        assert_eq!(settings.lock().unwrap().language, "system");

        save_language(tmp.path(), &settings, "de").unwrap();
        assert_eq!(settings.lock().unwrap().language, "de");
        assert_eq!(settings::load(tmp.path()).language, "de");
    }
}

import { Channel, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open, save } from '@tauri-apps/plugin-dialog'
import type { Api, LiveMessage } from './types'

export function tauriApi(): Api {
  return {
    appState: () => invoke('app_state'),
    engineRetry: () => invoke('engine_retry'),
    accountGet: () => invoke('account_get'),
    signIn: (key) => invoke('account_sign_in', { key }),
    signOut: () => invoke('account_sign_out'),
    setServer: (url) => invoke('settings_set_server', { url }),
    onboardingDone: () => invoke('onboarding_done'),
    identities: () => invoke('identities_list'),
    createIdentity: (profile) => invoke('identities_create', { profile }),
    identitiesImport: (paths) => invoke('identities_import', { paths }),
    identityExport: (id, path) => invoke('identity_export', { id, path }),
    pickSavePath: (name) => save({ defaultPath: name, filters: [{ name: 'Profile', extensions: ['fpprofile'] }] }),
    syncStatus: (id) => invoke('sync_status', { id }),
    syncEnable: (id) => invoke('sync_enable', { id }),
    syncDisable: (id) => invoke('sync_disable', { id }),
    syncNow: (id) => invoke('sync_now', { id }),
    syncResolve: (id, keep) => invoke('sync_resolve', { id, keep }),
    cloudProfiles: () => invoke('cloud_profiles'),
    cloudAdd: (syncId) => invoke('cloud_add', { syncId }),
    cloudRemove: (syncId) => invoke('cloud_remove', { syncId }),
    renameIdentity: (id, name) => invoke('identities_rename', { id, name }),
    deleteIdentity: (id, cloudCopy) => invoke('identities_delete', { id, cloudCopy }),
    detectAgents: () => invoke('agents_detect'),
    planConnect: (id) => invoke('agents_plan', { id }),
    revealPlan: (planId) => invoke('agents_plan_reveal', { planId }),
    connect: (id, planId) => invoke('agents_connect', { id, planId }),
    confirmLink: (accept) => invoke('account_link_confirm', { accept }),
    signInDismiss: () => invoke('signin_dismiss'),
    chatSend: (p) => invoke('chat_send', { agentId: p.agentId, scope: p.scope, projectId: p.projectId, prompt: p.prompt, resume: p.resume ?? null }),
    chatStop: (runId) => invoke('chat_stop', { runId }),
    approvalAnswer: (requestId, allow) => invoke('approval_answer', { requestId, allow }),
    tasksList: () => invoke('tasks_list'),
    tasksCreate: (input) => invoke('tasks_create', { input }),
    tasksUpdate: (id, input) => invoke('tasks_update', { id, input }),
    tasksDelete: (id) => invoke('tasks_delete', { id }),
    tasksRunNow: (id) => invoke('tasks_run_now', { id }),
    tasksContinue: (id, recordId) => invoke('tasks_continue', { id, recordId }),
    tasksDecline: (taskId, recordId) => invoke('tasks_decline', { taskId, recordId }),
    tasksStop: (id) => invoke('tasks_stop', { id }),
    tasksRuns: (id) => invoke('tasks_runs', { id }),
    projectsList: () => invoke('projects_list'),
    projectsAdd: (path) => invoke('projects_add', { path }),
    projectsCreate: (name) => invoke('projects_create', { name }),
    projectsRename: (id, name) => invoke('projects_rename', { id, name }),
    projectsRelocate: (id, path) => invoke('projects_relocate', { id, path }),
    projectsRemove: (id) => invoke('projects_remove', { id }),
    projectsReveal: (id) => invoke('projects_reveal', { id }),
    projectsRevealPath: (path) => invoke('projects_reveal_path', { path }),
    pickFolder: async () => {
      const picked = await open({ directory: true, multiple: false })
      return typeof picked === 'string' ? picked : null
    },
    pickProfileFiles: async () => {
      const picked = await open({ multiple: true, filters: [{ name: 'Profile', extensions: ['fpprofile'] }] })
      return Array.isArray(picked) ? picked : typeof picked === 'string' ? [picked] : []
    },
    handoffOpen: () => invoke('handoff_open'),
    handoffDone: () => invoke('handoff_done'),
    toastLater: () => invoke('toast_later'),
    showMainWindow: () => invoke('show_main_window'),
    mcpConfig: () => invoke('mcp_config'),
    mcpConfigReveal: () => invoke('mcp_config_reveal'),
    mcpConfigCopy: () => invoke('mcp_config_copy'),
    openExternal: (url) => invoke('open_external', { url }),
    autostartGet: () => invoke('autostart_get'),
    autostartSet: (enabled) => invoke('autostart_set', { enabled }),
    browsers: () => invoke('browsers_list'),
    browserOpen: (identityId) => invoke('browser_open', { identityId }),
    browserShow: (sessionId) => invoke('browser_show', { sessionId }),
    browserTuck: (sessionId) => invoke('browser_tuck', { sessionId }),
    browserClose: (sessionId) => invoke('browser_close', { sessionId }),
    browserThumbnail: (sessionId, maxWidth) => invoke('browser_thumbnail', { sessionId, maxWidth }),
    liveViewStart: (sessionId, maxWidth, onMessage) => {
      const onFrame = new Channel<LiveMessage>()
      onFrame.onmessage = onMessage
      return invoke('live_view_start', { sessionId, maxWidth, onFrame })
    },
    liveViewStop: (viewId) => invoke('live_view_stop', { viewId }),
    liveViewStopAll: () => invoke('live_view_stop_all'),
    identityDetail: (id) => invoke('identity_detail', { id }),
    identitySetProxy: (id, proxy) => invoke('identity_set_proxy', { id, proxy }),
    identityTestProxy: (id, proxy) => invoke('identity_test_proxy', { id, proxy }),
    identitySetStartUrl: (id, url) => invoke('identity_set_start_url', { id, url }),
    identitySetGroups: (id, groups) => invoke('identity_set_groups', { id, groups }),
    identityClearData: (id) => invoke('identity_clear_data', { id }),
    identityNewFingerprint: (id) => invoke('identity_new_fingerprint', { id }),
    deviceChoices: () => invoke('identities_device_choices'),
    kernelStatus: () => invoke('kernel_status'),
    kernelCatalog: () => invoke('kernel_catalog'),
    kernelInstall: (version) => invoke('kernel_install', { version }),
    kernelRemove: (version) => invoke('kernel_remove', { version }),
    kernelUse: (version) => invoke('kernel_use', { version }),
    kernelCheckUpdates: () => invoke('kernel_check_updates'),
    kernelSetAutoUpdate: (enabled) => invoke('kernel_set_auto_update', { enabled }),
    appUpdateState: () => invoke('app_update_state'),
    appUpdateCheck: () => invoke('app_update_check'),
    appUpdateDownload: () => invoke('app_update_download'),
    appUpdateRestart: (confirmed) => invoke('app_update_restart', { confirmed }),
    appUpdateSetAuto: (enabled) => invoke('app_update_set_auto', { enabled }),
    i18nGet: () => invoke('i18n_get'),
    i18nSet: (setting) => invoke('i18n_set', { setting }),
    on: (event, cb) => {
      let off: (() => void) | null = null
      let cancelled = false
      void listen(event, (e) => cb(e.payload as never)).then((u) => {
        if (cancelled) u()
        else off = u
      })
      return () => {
        cancelled = true
        off?.()
      }
    },
  }
}

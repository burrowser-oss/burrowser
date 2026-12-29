// Mirrors the shell's serde types (src-tauri/src/*.rs, crates/burrowser-agents/src/types.rs).

export interface User {
  id: string
  email: string
}
export interface Plan {
  name: string
  maxConcurrentBrowsers: number
}
export interface AccountInfo {
  user: User
  plan: Plan
}
export type AccountState = { state: 'out' } | { state: 'in'; account: AccountInfo; offline?: boolean }

/** 'signin': an agent wants to open a browser while nobody is signed in to Burrowser (no session). */
export type HandoffKind = 'captcha' | 'payment' | 'login' | 'manual' | 'posting' | 'signin'

export interface HandoffView {
  sessionId: string
  identity: string
  agent: string
  kind: HandoffKind
  host: string
  note?: string | null
  title: string
  text: string
  notifyTitle: string
  notifyBody: string
  primary: string
  opened: boolean
}

export interface AppSnapshot {
  version: string
  /** 'unavailable': the real engine did not start; engineError says why. */
  engine: 'preview' | 'engine' | 'unavailable'
  engineError?: string | null
  mcpUrl: string
  mcpListening: boolean
  sessions: number
  handoff: HandoffView | null
  queued: number
  license: 'account' | 'env' | 'none'
  serverUrl: string
  /** The server "Use default" goes back to: the website in release builds, the local server in debug builds. */
  defaultServerUrl: string
  onboarded: boolean
  trayStatus: string
  /** A browser is about to start while nobody is signed in: the sign-in sheet is up. 'agent' while an agent waits, 'person' while only the person does. */
  signIn?: 'agent' | 'person' | null
  /** The person's own Open waits for sign-in too (even when signIn is 'agent'): the sheet always comes up. */
  signInPerson?: boolean
  /** The engine download in progress, or the last one that failed; bw://kernel follows it. */
  kernelDownload?: KernelDownload | null
  /** Permission requests in conversations waiting for the person; they count as "needs you". */
  approvals?: number
}

/**
 * Which identities a conversation may use. Every new conversation starts with all of them;
 * all and groups are resolved by the shell when each run starts.
 */
export type ChatScope = { kind: 'all' } | { kind: 'group'; name: string } | { kind: 'identities'; ids: string[] }

/** Outcome of an import: what was added, what was refused, and the full list afterwards. */
export interface ImportReport {
  imported: IdentityView[]
  failed: { file: string; message: string }[]
  identities: IdentityView[]
}

/** When a task runs. Weekly days are 1-7, Monday = 1; times are "HH:MM" local. */
export type Schedule =
  | { kind: 'manual' }
  | { kind: 'daily'; at: string }
  | { kind: 'weekly'; days: number[]; at: string }
  | { kind: 'everyHours'; hours: number }

export type RunTrigger = 'scheduled' | 'catch_up' | 'manual' | 'continue'

/** A tool call the agent asked the person to allow. */
export interface PermissionRequest {
  id: string
  tool: string
  input: Record<string, unknown>
}

export type RunOutcome =
  | { status: 'running' }
  | { status: 'done' }
  | {
      status: 'needs_you'
      kind: string
      identity: string
      site: string | null
      note?: string | null
      /** For kind 'permission': what the run asked for (allow with tasksContinue, decline with tasksDecline). */
      permission?: PermissionRequest | null
    }
  | { status: 'failed'; reason: string }
  | { status: 'stopped' }
  | { status: 'missed' }

/** Times are Unix milliseconds. */
export interface RunRecord {
  id: string
  taskId: string
  trigger: RunTrigger
  startedAt: number
  endedAt: number | null
  outcome: RunOutcome
  summary: string | null
  agentSession: string | null
  costUsd: number | null
  /** The agent that ran it; missing on records from before this was kept. */
  agent?: AgentId | null
  /** Files the browser downloaded for this run (absolute paths); missing when none. */
  downloads?: string[]
}

export interface TaskInput {
  name: string
  prompt: string
  agentId: AgentId
  scope: ChatScope
  schedule: Schedule
  enabled: boolean
  notifyDone: boolean
  /** Empty or missing: the default project on create, the task's current project on edit. */
  projectId?: string
}

export type TaskStatus = 'needs_you' | 'running' | 'waiting' | 'done' | 'failed' | 'missed' | 'stopped' | 'idle'

export interface TaskView {
  id: string
  name: string
  prompt: string
  agent: AgentId
  scope: ChatScope
  schedule: Schedule
  enabled: boolean
  notifyDone: boolean
  projectId: string
  createdAt: number
  lastDue: number | null
  scheduleText: string
  /** The schedule inside a sentence: "every day at 9:00 AM" (for "It runs {when}."). */
  scheduleWhen: string
  /** Unix milliseconds of the next scheduled run; null when disabled or manual. */
  nextDue: number | null
  status: TaskStatus
  lastRun: RunRecord | null
  /** The conversation run in progress (subscribe to bw://chat with it), else null. */
  runId: string | null
}

export type IdentityStatus = 'needs' | 'working' | 'idle' | 'stopped'

export interface IdentityView {
  id: string
  name: string
  createdAt: number
  lastUsedAt?: number | null
  /** Groups the person put it in (plain names). */
  groups?: string[]
  tone: 0 | 1 | 2
  status: IdentityStatus
  sessionId?: string | null
  agent?: string | null
  /** Its browser is running. */
  running?: boolean
  sync?: SyncState
}

/** pending: changed here since the last upload; conflict: changed here and on another computer. */
export type SyncState = 'off' | 'synced' | 'pending' | 'syncing' | 'conflict'

export interface SyncStatus {
  state: SyncState
  syncedAt?: number | null
  /** What went wrong the last time, until a sync works. */
  problem?: CmdError | null
}

export type SyncChoice = 'thisComputer' | 'cloud'

/** A profile in the account's cloud. */
export interface CloudProfile {
  syncId: string
  name: string
  size?: number | null
  /** ISO time. */
  uploadedAt?: string | null
  /** Its id on this computer, when it is here. */
  localId?: string | null
}

export type OpenedBy = { kind: 'person' } | { kind: 'agent'; name?: string | null }

/** needs: a person must act; working: an agent drives it hidden; open: window on screen; tucked: hidden, idle. */
export type BrowserStatus = 'needs' | 'working' | 'open' | 'tucked'

export interface BrowserView {
  sessionId: string
  identityId: string
  identityName: string
  tone: 0 | 1 | 2
  url?: string | null
  title?: string | null
  host?: string | null
  shown: boolean
  openedBy: OpenedBy
  /** The conversation agent driving it now (e.g. "Claude Code"). */
  agent?: string | null
  status: BrowserStatus
  startedAt: number
  /** Conversation runs that opened or used it. */
  runIds?: string[]
}

export interface PersonaSummary {
  os: string
  /** Kernel version, when known. */
  browserVersion?: string | null
  screen?: string | null
  language?: string | null
  timezone?: string | null
  hardwareConcurrency: number
  deviceMemoryGb?: number | null
  /** Where the time zone and language come from: the proxy's location, this computer's own
   *  connection, or this computer's settings. */
  geoSource: GeoSource
  /** "Lisbon, Portugal". Null for 'computer', and for 'proxy' before the first open (then
   *  timezone and language are null too). */
  geoPlace?: string | null
  /** "Same as this computer", "Windows PC", "Mac", "Android phone (SM-S918U)". */
  device: string
  /** The WebGL renderer sites see; null when it is this computer's own. */
  gpu?: string | null
  /** The Chrome major in the user agent; null when the engine reports its own. */
  uaMajor?: number | null
  /** Set when the profile claims another system than this computer: what still comes from it. */
  deviceNote?: string | null
  /** The device chosen for the profile. */
  deviceId: Device
  /** Where its device came from: a real one from the device library or built into Burrowser,
   *  or generated from common hardware when no real one could be had. Null for this computer and a Mac. */
  deviceOrigin?: DeviceOrigin | null
}

export type DeviceOrigin = 'library' | 'builtin' | 'generated'

export type GeoSource = 'proxy' | 'network' | 'computer'

export type ProxyScheme = 'http' | 'https' | 'socks5'

export interface ProxyView {
  scheme: ProxyScheme
  host: string
  port: number
  username?: string | null
  hasPassword: boolean
  /** The keychain could not be read, so whether a password is saved is unknown. */
  passwordUnreadable?: boolean
}

/** What the proxy form sends. password: undefined keeps the saved one, '' removes it. */
export interface ProxyInput {
  scheme: ProxyScheme
  host: string
  port: number
  username?: string | null
  password?: string | null
}

/** The device a profile presents to sites, chosen when it is made (Mac only on a Mac). */
export type Device = 'host' | 'windows' | 'mac' | 'android'

/** A new profile with its settings, created in one step (nothing is created if any is refused). */
export interface NewProfile {
  name: string
  device?: Device
  /** password: empty or missing means none. */
  proxy?: ProxyInput | null
  startUrl?: string | null
  groups?: string[]
}

/** Where a proxy's traffic comes out. */
export interface ExitGeo {
  ip: string
  country: string
  countryCode: string
  city: string
  timezone: string
  languages: string[]
}

export type ProxyFailure = 'cannot_connect' | 'auth_failed' | 'timeout' | 'lookup_failed'

/** "Test proxy": the exit and round trip, or why it failed (plain text, never the password). */
export type ProxyTestResult =
  | { status: 'ok'; exit: ExitGeo; latencyMs: number }
  | { status: 'failed'; reason: ProxyFailure; message: string }

export interface SiteInfo {
  site: string
  cookieCount: number
  lastSeen?: number | null
}

export interface IdentityDetail {
  id: string
  name: string
  createdAt: number
  lastUsedAt?: number | null
  groups: string[]
  tone: 0 | 1 | 2
  persona: PersonaSummary
  proxy?: ProxyView | null
  startUrl?: string | null
  diskBytes: number
  signedInSites: SiteInfo[]
  sitesKnown: boolean
}

export interface KernelStatus {
  found: boolean
  version?: string | null
  path?: string | null
  supportsPresence?: boolean | null
  /** Where the path came from: BURROWSER_KERNEL, the local development build, or downloaded and updated by Burrowser. */
  source?: 'env' | 'dev' | 'managed' | null
}

/** An engine download in progress, or the last one that failed (error set). */
export interface KernelDownload {
  /** No usable engine yet: onboarding shows it, and opening a browser waits for it. */
  first: boolean
  version?: string | null
  received: number
  total?: number | null
  /** Why it failed, in plain words. */
  error?: string | null
}

export type KernelEvent =
  | { kind: 'progress'; download: KernelDownload }
  /** The download or check ended well; version is what was installed, if anything. */
  | { kind: 'done'; version?: string | null }
  | { kind: 'failed'; download: KernelDownload }

/** Where Burrowser's own update is. Follow bw://app-update. */
export type AppUpdateStatus =
  /** This build has no updater (no signing key). */
  | { state: 'off' }
  | { state: 'idle' }
  | { state: 'checking' }
  | { state: 'upToDate' }
  /** Not downloading: automatic download is off, or this install is updated by hand. */
  | { state: 'available'; version: string; notes: string | null }
  | { state: 'downloading'; version: string; received: number; total: number | null }
  /** Downloaded; installs at Restart to update or when Burrowser quits. */
  | { state: 'ready'; version: string }
  /** The last check or download failed; version when a download did. */
  | { state: 'failed'; error: string; version: string | null }

export interface AppUpdateView {
  currentVersion: string
  status: AppUpdateStatus
  /** self: Burrowser replaces itself; manual: the person downloads the new version (MSI, deb, rpm). */
  installKind: 'self' | 'manual'
  autoDownload: boolean
  lastCheckedAt: number | null
  /** The page for "Download the new version". */
  downloadUrl: string
  /** Set while this version is older than the oldest one the server supports. */
  required: { minSupported: string; latest: string } | null
}

/** An engine version on this computer. Ids are "<version>-<build>". */
export interface KernelInstalled {
  id: string
  version: string
  label: string
  sizeBytes?: number | null
  /** The next browser opens with it. */
  active: boolean
  /** Downloaded; browsers switch to it the next time none is open. */
  pending: boolean
  pinned: boolean
  /** Kept to go back to if a newer one fails to start. */
  previous: boolean
  /** A running browser uses it. */
  inUse: boolean
}

export interface KernelRelease {
  id: string
  version: string
  label: string
  installed: boolean
}

/** Everything Settings "Browser engine" shows. */
export interface KernelCatalog {
  /** Burrowser downloads and updates the engine itself (false for BURROWSER_KERNEL or a development build). */
  managed: boolean
  active?: string | null
  /** Unix ms of the last finished update check. */
  lastCheckedAt?: number | null
  autoUpdate: boolean
  pinned?: string | null
  /** Newest first. */
  installed: KernelInstalled[]
  /** Versions offered for this computer, newest first. */
  available: KernelRelease[]
  catalogError?: string | null
  download?: KernelDownload | null
  lastFallback?: { from: string; to: string; at: number } | null
}

export type AgentId = 'claude' | 'codex' | 'gemini' | 'cursor' | 'openclaw' | 'hermes' | 'claude-desktop' | 'opencode' | 'copilot' | 'grok' | 'qwen' | 'windsurf' | 'cline' | 'kiro'

export interface AgentInfo {
  id: AgentId
  name: string
  installed: boolean
  evidence: string[]
  bin?: string
  version?: string
  connected: boolean
  connectable: boolean
  chat: 'ready' | 'external'
  note?: string
  /** What a chat with this agent cannot fully restrict or do; shown under the agent picker. */
  containmentNote?: string
  docsUrl: string
  installCommand?: string
}

export type ConnectStep =
  | { kind: 'file'; path: string; before: string; after: string }
  | { kind: 'command'; argv: string[]; display: string }

/** Masked by the shell: tokens show as bullets plus the last 4 characters. */
export interface ConnectPlan {
  id: string
  agentId: AgentId
  steps: ConnectStep[]
  secret: string
}

export type ChatEvent =
  | { type: 'init'; sessionId?: string; model?: string; mcpOk?: boolean }
  | { type: 'text'; id: string; text: string }
  | { type: 'tool'; id: string; name: string; input: Record<string, unknown> }
  | { type: 'tool_result'; id: string; ok: boolean; output?: string }
  | { type: 'notice'; text: string }
  /** The agent asks the person to allow a tool call (answer with approvalAnswer). */
  | { type: 'permission'; id: string; tool: string; input: Record<string, unknown> }
  | { type: 'permission_answered'; id: string; allowed: boolean; reason?: 'declined' | 'stopped' | 'closed' | 'cancelled' }
  /** The browser finished a download the run started; `path` is absolute. */
  | { type: 'download'; path: string }
  | {
      type: 'done'
      ok: boolean
      result?: string
      error?: string
      costUsd?: number
      durationMs?: number
      sessionId?: string
    }

/** What a live view sends: a frame (a JPEG data URL), or the end when the browser closed. */
export type LiveMessage =
  | { type: 'frame'; src: string; source: 'screencast' | 'capture' }
  | { type: 'ended' }
  /** The shell stopped the view (window hidden, or another view took its place). */
  | { type: 'stopped' }

export interface ProjectView {
  id: string
  name: string
  path: string
  createdAt: number
  isDefault: boolean
  /** The folder is gone from disk. */
  missing: boolean
}

/** A UI language code. */
export type Lang = 'en' | 'zh-CN' | 'zh-TW' | 'ja' | 'ko' | 'es' | 'pt-BR' | 'de' | 'fr'

/** The language setting ("system" or a code) and the language it resolves to. */
export interface I18nState {
  setting: string
  lang: Lang
}

export interface CmdError {
  code: string
  message: string
}

export interface Events {
  'bw://state': AppSnapshot
  'bw://identities': IdentityView[]
  'bw://browsers': BrowserView[]
  /** An error from the tray or another background action, shown as a toast. */
  'bw://notice': { tone: 'error' | 'success'; title: string; body?: string }
  'bw://account': AccountState
  /** The sync state of a profile changed; read it again. */
  'bw://sync': { id: string }
  'bw://chat': { runId: string; event: ChatEvent }
  'bw://signin-error': CmdError
  /** A task or its runs changed; reload that task. */
  'bw://tasks': { taskId: string }
  /** The project list changed; reload it. */
  'bw://projects': undefined
  /** Every handoff end. The body says the window is tucked away only after its hide was seen. */
  'bw://handed-back': { tone: 'error' | 'success'; title: string; body: string }
  /** The tray asks for a screen; confirmRestart asks "Restart to update" first (something would be interrupted). */
  'bw://navigate': { section: 'tasks' | 'settings'; confirmRestart?: boolean }
  /** A sign-in link was checked; ask the person before storing it. */
  'bw://signin-confirm': AccountInfo
  /** Engine download progress (at most about 4 a second), done and failed. */
  'bw://kernel': KernelEvent
  /** Burrowser's own update, after every change (progress at most about 4 a second). */
  'bw://app-update': AppUpdateView
  /** The language setting changed (here or from the tray). */
  'bw://language': I18nState
}

export interface Api {
  appState(): Promise<AppSnapshot>
  /** Restarts Burrowser so it tries the engine again. */
  engineRetry(): Promise<void>
  accountGet(): Promise<AccountState>
  signIn(key: string): Promise<AccountState>
  signOut(): Promise<AccountState>
  setServer(url: string): Promise<AppSnapshot>
  onboardingDone(): Promise<void>
  identities(): Promise<IdentityView[]>
  createIdentity(profile: NewProfile): Promise<IdentityView[]>
  /** Imports profile files (.fpprofile); files that fail are reported, not thrown. */
  identitiesImport(paths: string[]): Promise<ImportReport>
  /** Writes the profile, sign-ins and proxy password included, to one file (refused while it is open). */
  identityExport(id: string, path: string): Promise<void>
  /** Asks where to save; null when cancelled. */
  pickSavePath(name: string): Promise<string | null>
  syncStatus(id: string): Promise<SyncStatus>
  /** Uploads the profile; on failure sync stays off. */
  syncEnable(id: string): Promise<SyncStatus>
  /** Removes the cloud copy; the profile stays on every computer that has it. */
  syncDisable(id: string): Promise<SyncStatus>
  syncNow(id: string): Promise<SyncStatus>
  /** Ends a conflict: the chosen copy replaces the other one. */
  syncResolve(id: string, keep: SyncChoice): Promise<SyncStatus>
  cloudProfiles(): Promise<CloudProfile[]>
  /** Puts a profile synced from another computer on this one. */
  cloudAdd(syncId: string): Promise<IdentityView[]>
  cloudRemove(syncId: string): Promise<void>
  renameIdentity(id: string, name: string): Promise<IdentityView[]>
  /** `cloudCopy`: its cloud copy too. When that fails nothing is deleted. */
  deleteIdentity(id: string, cloudCopy: boolean): Promise<IdentityView[]>
  detectAgents(): Promise<AgentInfo[]>
  planConnect(id: AgentId): Promise<ConnectPlan>
  /** The same plan with tokens visible, on explicit request. */
  revealPlan(planId: string): Promise<ConnectPlan>
  /** Applies exactly the plan with this id. */
  connect(id: AgentId, planId: string): Promise<AgentInfo>
  /** Answer to "Sign in as <email>?" after a sign-in link. */
  confirmLink(accept: boolean): Promise<AccountState>
  /** The person closed the sign-in sheet: whatever waited for it (an Open, an agent) fails. */
  signInDismiss(): Promise<void>
  /** Rejects with code 'empty_scope' when the scope holds no identity. */
  chatSend(p: { agentId: AgentId; scope: ChatScope; projectId: string; prompt: string; resume?: string }): Promise<{ runId: string; live: boolean }>
  chatStop(runId: string): Promise<boolean>
  /** Answers a permission card. False when the request is no longer waiting. */
  approvalAnswer(requestId: string, allow: boolean): Promise<boolean>
  tasksList(): Promise<TaskView[]>
  tasksCreate(input: TaskInput): Promise<TaskView>
  tasksUpdate(id: string, input: TaskInput): Promise<TaskView>
  tasksDelete(id: string): Promise<void>
  /** Resolves to the run record id. Rejects with code 'starting' while Burrowser is still starting. */
  tasksRunNow(id: string): Promise<string>
  tasksContinue(id: string, recordId: string): Promise<string>
  /** Declines the request a run stopped on (outcome kind 'permission'); the run becomes failed. */
  tasksDecline(taskId: string, recordId: string): Promise<void>
  tasksStop(id: string): Promise<boolean>
  /** Newest first. */
  tasksRuns(id: string): Promise<RunRecord[]>
  projectsList(): Promise<ProjectView[]>
  /** Rejects with code 'already_added' when the folder is already a project. */
  projectsAdd(path: string): Promise<ProjectView>
  /** Creates a folder under ~/Burrowser. */
  projectsCreate(name: string): Promise<ProjectView>
  projectsRename(id: string, name: string): Promise<ProjectView>
  projectsRelocate(id: string, path: string): Promise<ProjectView>
  /** Forgets the project, the folder stays. Rejects for the default project. */
  projectsRemove(id: string): Promise<void>
  /** Shows the project folder in the file manager. */
  projectsReveal(id: string): Promise<void>
  /** Shows a file inside a project (a download) in the file manager; refused outside projects. */
  projectsRevealPath(path: string): Promise<void>
  /** Folder picker; null when cancelled. */
  pickFolder(): Promise<string | null>
  /** Asks for profile files to import; [] when the dialog is cancelled. */
  pickProfileFiles(): Promise<string[]>
  handoffOpen(): Promise<void>
  handoffDone(): Promise<void>
  toastLater(): Promise<void>
  showMainWindow(): Promise<void>
  /** Masked, for display. */
  mcpConfig(): Promise<string>
  mcpConfigReveal(): Promise<string>
  /** Copies the full config from the shell; rejects if the clipboard did not take it. */
  mcpConfigCopy(): Promise<void>
  openExternal(url: string): Promise<void>
  autostartGet(): Promise<boolean>
  autostartSet(enabled: boolean): Promise<boolean>
  browsers(): Promise<BrowserView[]>
  /** Opens the identity's browser for the person and shows the window. */
  browserOpen(identityId: string): Promise<BrowserView[]>
  browserShow(sessionId: string): Promise<BrowserView[]>
  browserTuck(sessionId: string): Promise<BrowserView[]>
  browserClose(sessionId: string): Promise<BrowserView[]>
  /** An image URL of the page (a JPEG data URL from the shell). */
  browserThumbnail(sessionId: string, maxWidth: number): Promise<string>
  /**
   * Starts a live view of the page (at most `maxWidth` device pixels wide); messages arrive on
   * `onMessage`. Resolves to the view's id for liveViewStop. Never brings the window forward.
   */
  liveViewStart(sessionId: string, maxWidth: number, onMessage: (m: LiveMessage) => void): Promise<string>
  liveViewStop(viewId: string): Promise<boolean>
  /** Stops every live view (called when the UI loads, so a reloaded page leaves none behind). */
  liveViewStopAll(): Promise<void>
  identityDetail(id: string): Promise<IdentityDetail>
  identitySetProxy(id: string, proxy: ProxyInput | null): Promise<IdentityDetail>
  /** Tests the form's proxy (not saved); password undefined means the saved one. */
  identityTestProxy(id: string, proxy: ProxyInput): Promise<ProxyTestResult>
  identitySetStartUrl(id: string, url: string | null): Promise<IdentityDetail>
  /** Replaces the identity's groups; empty names and repeats are dropped. */
  identitySetGroups(id: string, groups: string[]): Promise<IdentityDetail>
  identityClearData(id: string): Promise<IdentityDetail>
  /** "New fingerprint": a new device-based fingerprint for the device the profile has (refused while it is open). */
  identityNewFingerprint(id: string): Promise<IdentityDetail>
  /** The devices "New profile" offers; Android only when the engine can present one. */
  deviceChoices(): Promise<Device[]>
  kernelStatus(): Promise<KernelStatus>
  kernelCatalog(): Promise<KernelCatalog>
  /** Downloads a version (an id from kernelCatalog) and pins it. Progress arrives on bw://kernel. */
  kernelInstall(version: string): Promise<KernelCatalog>
  /** Rejects with 'kernel_active' or 'kernel_in_use' for the version in use. */
  kernelRemove(version: string): Promise<KernelCatalog>
  /** Pins an installed version; null goes back to automatic. */
  kernelUse(version: string | null): Promise<KernelCatalog>
  /** Asks the server now and downloads what is due; resolves when that is done. */
  kernelCheckUpdates(): Promise<KernelCatalog>
  kernelSetAutoUpdate(enabled: boolean): Promise<boolean>
  appUpdateState(): Promise<AppUpdateView>
  /** Asks now; downloads when automatic download is on. Failures show in the returned status. */
  appUpdateCheck(): Promise<AppUpdateView>
  /** Downloads the available version (automatic download off, or Try again). */
  appUpdateDownload(): Promise<AppUpdateView>
  /** Installs and restarts. Rejects with 'confirm_restart' (message: the question) while browsers are open or agents work, unless confirmed. */
  appUpdateRestart(confirmed: boolean): Promise<void>
  appUpdateSetAuto(enabled: boolean): Promise<AppUpdateView>
  i18nGet(): Promise<I18nState>
  /** "system" or a language code; anything else is stored as "system". Emits bw://language. */
  i18nSet(setting: string): Promise<I18nState>
  on<E extends keyof Events>(event: E, cb: (payload: Events[E]) => void): () => void
}

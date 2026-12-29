// In-browser stand-in for the Tauri shell, for UI development and screenshots.
// Select a starting state with ?scenario=<name>; see SCENARIOS below.
import { maskSecret } from '../lib/diff'
import { resolveScope, scopeProblem } from '../lib/scope'
import inboxJsonl from '../../../crates/burrowser-agents/fixtures/claude-inbox.jsonl?raw'
import thumbMail from '../assets/preview/mail.jpg'
import thumbShop from '../assets/preview/shop.jpg'
import thumbTravel from '../assets/preview/travel.jpg'
import thumbDocs from '../assets/preview/docs.jpg'
import thumbLogin from '../assets/preview/login.jpg'
import thumbNews from '../assets/preview/news.jpg'
import type {
  AppUpdateView,
  AccountState,
  AgentId,
  AgentInfo,
  Api,
  AppSnapshot,
  BrowserView,
  ChatEvent,
  ChatScope,
  CloudProfile,
  ConnectPlan,
  Device,
  Events,
  HandoffView,
  I18nState,
  IdentityDetail,
  IdentityView,
  KernelCatalog,
  KernelDownload,
  KernelInstalled,
  KernelRelease,
  KernelStatus,
  PersonaSummary,
  ProxyFailure,
  ProxyTestResult,
  ProjectView,
  ProxyView,
  RunRecord,
  SyncStatus,
  TaskInput,
  TaskStatus,
  TaskView,
} from './types'
import { sortTasks } from '../lib/tasks'
import { openWait } from '../lib/engine'
import { en, isLang, translate, type Lang, type T } from '../i18n/core'

const TITLES: Record<string, string> = {
  'mail.larkmail.example': 'Inbox (3) - Larkmail',
  'fernway.example': 'Checkout - Fernway Outfitters',
  'skylark.example': 'Lisbon to Tokyo - Skylark Travel',
  'notebook.example': 'Quarterly planning - Notebook',
  'app.cobaltcrm.example': 'Sign in - Cobalt CRM',
  'morningledger.example': 'The Morning Ledger',
}

const THUMBS: Record<string, string> = {
  'mail.larkmail.example': thumbMail,
  'fernway.example': thumbShop,
  'skylark.example': thumbTravel,
  'notebook.example': thumbDocs,
  'app.cobaltcrm.example': thumbLogin,
  'morningledger.example': thumbNews,
}

/** The sample picture of a page (fictional sites; the recorded LinkedIn steps reuse two of them). */
function thumbFor(b: Pick<BrowserView, 'url' | 'host'>): string | undefined {
  if (b.host === 'www.linkedin.com') return b.url?.includes('/login') ? thumbLogin : thumbMail
  return b.host ? THUMBS[b.host] : undefined
}

const images = new Map<string, HTMLImageElement>()
function loadImage(src: string): Promise<HTMLImageElement> {
  const have = images.get(src)
  if (have?.complete) return Promise.resolve(have)
  return new Promise((resolve, reject) => {
    const img = have ?? new Image()
    images.set(src, img)
    img.onload = () => resolve(img)
    img.onerror = reject
    if (!have) img.src = src
  })
}

/**
 * A sample live frame: the page's picture scrolling slowly, with a pointer moving over it, so
 * the panel looks alive in the browser preview. Plain picture where there is no canvas.
 */
async function sampleFrame(src: string, t: number, width: number): Promise<string> {
  const canvas = typeof document !== 'undefined' ? document.createElement('canvas') : null
  const ctx = canvas?.getContext('2d')
  if (!canvas || !ctx) return src
  const img = await loadImage(src)
  const w = Math.min(width, img.naturalWidth || width)
  const scale = w / (img.naturalWidth || w)
  const fullH = (img.naturalHeight || w * 0.625) * scale
  const h = Math.round(Math.min(fullH, w * 0.625))
  canvas.width = w
  canvas.height = h
  const room = Math.max(0, fullH - h)
  const y = room * (0.5 - 0.5 * Math.cos(t / 9))
  ctx.drawImage(img, 0, -y, w, fullH)
  return canvas.toDataURL('image/jpeg', 0.6)
}

const TOKEN = '3f9a6c1e8b0d4f2a9c7e5b3d1f0a8c6e4b2d0f9e7c5a3b1d9f8e6c4a2b0d1c21e'
const MIN = 60_000

type Scenario =
  // the first profile changed here and on another computer
  | 'sync-conflict'
  // the second project's folder is gone from disk
  | 'project-missing'
  // a conversation where Claude Code asks to run a command outside its project
  | 'permission'
  // a conversation where the browser downloads a file into the project
  | 'download'
  // the Inbox task stopped on a permission request
  | 'task-permission'
  // signed out: the main UI works; the sign-in sheet comes up when a browser has to start
  | 'signed-out'
  | 'settings-signed-out'
  | 'signin'
  | 'signin-error'
  | 'toast-signin'
  | 'onboarding'
  | 'onboarding-none'
  | 'chat-empty'
  | 'chat'
  | 'chat-running'
  | 'chat-done'
  | 'chat-error'
  // a run that used two identities and is still going: the live panel with its switcher
  | 'chat-live'
  // the same, on a kernel whose hidden window stops drawing: only unchanged captures arrive
  | 'chat-live-paused'
  // a conversation limited to the group Home (Shop and Personal)
  | 'chat-scope'
  // the Tasks list with three tasks: needs you, done, never run
  | 'tasks'
  | 'tasks-empty'
  | 'identities'
  | 'identities-empty'
  | 'identities-error'
  | 'agents'
  | 'settings'
  | 'loading'
  | 'toast'
  | 'signin-link'
  | 'browsers'
  | 'browsers-empty'
  | 'browsers-none'
  | 'browsers-error'
  | 'identity'
  | 'identity-idle'
  | 'identity-error'
  | 'settings-engine-missing'
  // an engine update downloading, and a pinned version
  | 'settings-engine-update'
  // first run: the engine downloads while the person sets up
  | 'onboarding-engine'
  // first run: the engine download failed
  | 'onboarding-engine-failed'
  // first run done but the engine still downloading: Open waits
  | 'identities-engine'
  | 'engine-down'
  // Burrowser's own update: downloading (one browser open, so restarting asks first)
  | 'settings-update-downloading'
  // downloaded and waiting for a restart (one browser open)
  | 'settings-update-ready'
  // automatic download off: a newer version waits for the person
  | 'settings-update-available'
  // a build without the update signing key
  | 'settings-update-off'
  // installed from MSI, deb or rpm: only "Download the new version"
  | 'settings-update-manual'
  // below the server's minimum version: the banner over every screen
  | 'update-required'

export const SCENARIOS: Scenario[] = [
  'signed-out',
  'sync-conflict',
  'settings-signed-out',
  'signin',
  'signin-error',
  'toast-signin',
  'onboarding',
  'onboarding-none',
  'chat-empty',
  'chat',
  'chat-running',
  'chat-done',
  'chat-error',
  'chat-live',
  'chat-live-paused',
  'chat-scope',
  'tasks',
  'tasks-empty',
  'identities',
  'identities-empty',
  'identities-error',
  'agents',
  'settings',
  'loading',
  'toast',
  'signin-link',
  'browsers',
  'browsers-empty',
  'browsers-none',
  'browsers-error',
  'identity',
  'identity-idle',
  'identity-error',
  'settings-engine-missing',
  'settings-engine-update',
  'onboarding-engine',
  'onboarding-engine-failed',
  'identities-engine',
  'engine-down',
  'settings-update-downloading',
  'settings-update-ready',
  'settings-update-available',
  'settings-update-off',
  'settings-update-manual',
  'update-required',
  'project-missing',
  'permission',
  'download',
  'task-permission',
]

/** Minimal stream-json reader (the shell uses the Rust parser; this only feeds the mock). */
function parseFixture(jsonl: string): ChatEvent[] {
  const out: ChatEvent[] = []
  let n = 0
  for (const line of jsonl.split('\n')) {
    if (!line.trim()) continue
    const v = JSON.parse(line)
    if (v.type === 'system' && v.subtype === 'init') {
      const mcp = (v.mcp_servers ?? []).find((m: { name: string }) => m.name === 'burrowser')
      out.push({ type: 'init', sessionId: v.session_id, model: v.model, mcpOk: mcp ? mcp.status === 'connected' : undefined })
    } else if (v.type === 'assistant') {
      for (const b of v.message.content) {
        if (b.type === 'text') out.push({ type: 'text', id: `${v.message.id}:${++n}`, text: b.text })
        if (b.type === 'tool_use') out.push({ type: 'tool', id: b.id, name: b.name, input: b.input })
      }
    } else if (v.type === 'user') {
      for (const b of v.message.content) {
        if (b.type !== 'tool_result') continue
        const text = typeof b.content === 'string' ? b.content : b.content.map((c: { text: string }) => c.text).join('\n')
        out.push({ type: 'tool_result', id: b.tool_use_id, ok: !b.is_error, output: text })
      }
    } else if (v.type === 'result') {
      out.push({ type: 'done', ok: !v.is_error, result: v.result, durationMs: v.duration_ms, costUsd: v.total_cost_usd, sessionId: v.session_id })
    }
  }
  return out
}

const INBOX = parseFixture(inboxJsonl)
export const PERMISSION_PROMPT = 'How many files are in my Documents folder?'
export const DOWNLOAD_PROMPT = 'Download my latest invoice from the shop'
export const DEMO_PROMPT = 'Find the three newest messages from recruiters on LinkedIn and draft short replies. Don\'t send anything.'

function agents(none = false): AgentInfo[] {
  const base = (id: AgentInfo['id'], name: string, extra: Partial<AgentInfo> = {}): AgentInfo => ({
    id,
    name,
    installed: false,
    evidence: [],
    connected: false,
    connectable: true,
    chat: 'external',
    docsUrl: 'https://burrowser.com/docs/mcp',
    ...extra,
  })
  if (none)
    return [
      base('claude', 'Claude Code', { chat: 'ready', installCommand: 'curl -fsSL https://claude.ai/install.sh | bash', docsUrl: 'https://code.claude.com/docs/en/setup' }),
      base('codex', 'Codex', { chat: 'ready', installCommand: 'npm i -g @openai/codex' }),
      base('opencode', 'OpenCode', { chat: 'ready' }),
      base('gemini', 'Gemini CLI', { chat: 'ready' }),
      base('cursor', 'Cursor'),
      base('openclaw', 'OpenClaw'),
      base('hermes', 'Hermes', { chat: 'ready' }),
      base('claude-desktop', 'Claude Desktop'),
    ]
  return [
    base('claude', 'Claude Code', {
      installed: true,
      chat: 'ready',
      version: '2.1.211',
      bin: '/Users/you/.local/bin/claude',
      evidence: ['/Users/you/.local/bin/claude'],
    }),
    base('codex', 'Codex', {
      installed: true,
      chat: 'ready',
      version: '0.98.0',
      bin: '/opt/homebrew/bin/codex',
      evidence: ['/opt/homebrew/bin/codex'],
      connected: true,
      containmentNote: 'Codex keeps its file-patch tool and can start helper agents, all locked in a read-only sandbox with approvals off.',
    }),
    base('opencode', 'OpenCode', {
      installed: true,
      chat: 'ready',
      version: '1.18.30',
      bin: '/Users/you/.opencode/bin/opencode',
      evidence: ['/Users/you/.opencode/bin/opencode'],
      containmentNote: 'OpenCode shows each browser action once it finishes, not while it runs. Its own tools are off in these chats.',
    }),
    base('hermes', 'Hermes', {
      installed: true,
      chat: 'ready',
      version: '1.4.2',
      bin: '/Users/you/.local/bin/hermes',
      evidence: ['/Users/you/.local/bin/hermes'],
      containmentNote:
        'Hermes keeps its own file, terminal and web tools in these chats; Burrowser declines anything that asks permission. Hermes stops waiting on a browser action after 5 minutes.',
    }),
    base('cursor', 'Cursor', { evidence: ['/Users/you/.cursor'], note: 'Expected to work. Not verified with Cursor yet.' }),
    base('gemini', 'Gemini CLI', { chat: 'ready' }),
    base('openclaw', 'OpenClaw', { chat: 'ready' }),
    base('copilot', 'GitHub Copilot', { chat: 'ready' }),
    base('grok', 'Grok Build', { chat: 'ready' }),
    base('qwen', 'Qwen Code', { chat: 'ready' }),
    base('claude-desktop', 'Claude Desktop', {
      installed: true,
      evidence: ['/Applications/Claude.app'],
      note: 'After connecting, quit and reopen Claude Desktop.',
    }),
  ]
}

function identities(now: number): IdentityView[] {
  return [
    { id: 'i-work', name: 'Work', groups: ['Jobs'], createdAt: now - 40 * 86_400_000, lastUsedAt: now - 4 * MIN, tone: 0, status: 'idle' },
    { id: 'i-shop', name: 'Shop', groups: ['Home'], createdAt: now - 20 * 86_400_000, lastUsedAt: now - 2 * MIN, tone: 2, status: 'working', sessionId: 's-shop', agent: 'Codex', running: true },
    { id: 'i-personal', name: 'Personal', groups: ['Home'], createdAt: now - 10 * 86_400_000, lastUsedAt: now - 3 * 86_400_000, tone: 1, status: 'idle' },
    { id: 'i-research', name: 'Research', groups: ['Jobs'], createdAt: now - 6 * 86_400_000, lastUsedAt: now - 26 * 60 * MIN, tone: 0, status: 'stopped' },
  ]
}

/** The Browsers screen with four running browsers in every state. */
function browserWorld(now: number): { ids: IdentityView[]; browsers: BrowserView[] } {
  const ids: IdentityView[] = [
    { id: 'i-shop', name: 'Shop', groups: ['Home'], createdAt: now - 20 * 86_400_000, lastUsedAt: now - 1 * MIN, tone: 2, status: 'needs', sessionId: 's-shop', agent: 'Codex', running: true },
    { id: 'i-work', name: 'Work', groups: ['Jobs'], createdAt: now - 40 * 86_400_000, lastUsedAt: now - 2 * MIN, tone: 0, status: 'working', sessionId: 's-work', agent: 'Claude Code', running: true },
    { id: 'i-travel', name: 'Travel', createdAt: now - 12 * 86_400_000, lastUsedAt: now - 6 * MIN, tone: 1, status: 'working', sessionId: 's-travel', running: true },
    { id: 'i-news', name: 'Reading', createdAt: now - 9 * 86_400_000, lastUsedAt: now - 48 * MIN, tone: 0, status: 'working', sessionId: 's-news', running: true },
    { id: 'i-personal', name: 'Personal', groups: ['Home'], createdAt: now - 10 * 86_400_000, lastUsedAt: now - 3 * 86_400_000, tone: 1, status: 'idle' },
    { id: 'i-research', name: 'Research', groups: ['Jobs'], createdAt: now - 6 * 86_400_000, lastUsedAt: now - 26 * 60 * MIN, tone: 2, status: 'stopped' },
  ]
  const browsers: BrowserView[] = [
    {
      sessionId: 's-shop', identityId: 'i-shop', identityName: 'Shop', tone: 2, status: 'needs', shown: false,
      url: 'https://fernway.example/checkout', host: 'fernway.example', title: 'Checkout - Fernway Outfitters',
      openedBy: { kind: 'agent', name: 'codex' }, startedAt: now - 9 * MIN,
    },
    {
      sessionId: 's-work', identityId: 'i-work', identityName: 'Work', tone: 0, status: 'working', shown: false,
      url: 'https://mail.larkmail.example/inbox', host: 'mail.larkmail.example', title: 'Inbox (3) - Larkmail',
      openedBy: { kind: 'agent', name: 'claude-code' }, agent: 'Claude Code', startedAt: now - 14 * MIN,
    },
    {
      sessionId: 's-travel', identityId: 'i-travel', identityName: 'Travel', tone: 1, status: 'open', shown: true,
      url: 'https://skylark.example/flights/LIS-HND', host: 'skylark.example', title: 'Lisbon to Tokyo - Skylark Travel',
      openedBy: { kind: 'person' }, startedAt: now - 6 * MIN,
    },
    {
      sessionId: 's-news', identityId: 'i-news', identityName: 'Reading', tone: 0, status: 'tucked', shown: false,
      url: 'https://morningledger.example/', host: 'morningledger.example', title: 'The Morning Ledger',
      openedBy: { kind: 'person' }, startedAt: now - 48 * MIN,
    },
  ]
  return { ids, browsers }
}

const PERSONA: PersonaSummary = {
  os: 'macOS',
  browserVersion: '158.0.8127.37',
  screen: '1512x982',
  language: 'en-US',
  timezone: 'Europe/Lisbon',
  hardwareConcurrency: 10,
  deviceMemoryGb: 8,
  geoSource: 'computer',
  geoPlace: null,
  device: 'Same as this computer',
  gpu: null,
  uaMajor: 158,
  deviceNote: null,
  deviceId: 'host',
  deviceOrigin: null,
}

/** What a stand-in profile of each device looks like on this (Mac) preview. */
const DEVICE_PERSONA: Record<Device, Partial<PersonaSummary>> = {
  host: {},
  windows: {
    os: 'Windows',
    screen: '1536x864',
    hardwareConcurrency: 8,
    device: 'Windows PC',
    deviceId: 'windows',
    deviceOrigin: 'generated',
    gpu: 'ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11-31.0.15.3699)',
    deviceNote: 'This profile looks like a Windows PC. Fonts and some graphics details still come from this computer.',
  },
  mac: { device: 'Mac', deviceId: 'mac' },
  android: {
    os: 'Android',
    screen: '384x824',
    hardwareConcurrency: 8,
    device: 'Android phone (SM-S918U)',
    deviceId: 'android',
    deviceOrigin: 'builtin',
    gpu: 'ANGLE (Qualcomm, Adreno (TM) 740, OpenGL ES 3.2)',
    deviceNote: 'This profile looks like an Android phone. Fonts and some graphics details still come from this computer.',
  },
}

/** Where every stand-in proxy comes out (as identityTestProxy answers). */
const MOCK_EXIT = { ip: '203.0.113.7', country: 'Portugal', countryCode: 'PT', city: 'Lisbon', timezone: 'Europe/Lisbon', languages: ['pt-PT'] }

/** Like the engine: with a proxy, the time zone and language of its exit. */
function personaFor(proxy: ProxyView | undefined, device: Device = 'host'): PersonaSummary {
  const base = { ...PERSONA, ...DEVICE_PERSONA[device] }
  if (!proxy) return base
  return { ...base, timezone: MOCK_EXIT.timezone, language: MOCK_EXIT.languages[0], geoSource: 'proxy', geoPlace: `${MOCK_EXIT.city}, ${MOCK_EXIT.country}` }
}

const SIGNED_IN: AccountState = {
  state: 'in',
  account: { user: { id: 'u1', email: 'maya@northwind.studio' }, plan: { name: 'Free', maxConcurrentBrowsers: 1 } },
}

const DAY = 86_400_000

/** Rust's `schedule::describe` (alone) and `describe_when` (inside a sentence), in English.
 * The lowercasing below only fakes `describe_when` for the preview: production text comes from
 * Rust's per-language keys, so never copy this into production code. */
function scheduleText(s: TaskInput['schedule'], inSentence = false): string {
  const start = (text: string) => (inSentence ? text.charAt(0).toLowerCase() + text.slice(1) : text)
  if (s.kind === 'manual') return start('Only when you run it')
  if (s.kind === 'everyHours') return start(s.hours === 1 ? 'Every hour' : `Every ${s.hours} hours`)
  const [h, m] = s.at.split(':').map(Number)
  const clock = `${h % 12 === 0 ? 12 : h % 12}:${String(m).padStart(2, '0')} ${h < 12 ? 'AM' : 'PM'}`
  if (s.kind === 'daily') return start(`Every day at ${clock}`)
  if (s.days.length === 0) return inSentence ? 'on no day' : 'No days picked'
  const names = ['Mondays', 'Tuesdays', 'Wednesdays', 'Thursdays', 'Fridays', 'Saturdays', 'Sundays']
  const list = [...s.days].sort((a, b) => a - b).map((d) => names[d - 1])
  const head = list.length > 1 ? `${list.slice(0, -1).join(', ')} and ${list[list.length - 1]}` : list[0]
  return `${head} at ${clock}`
}

function mockTasks(now: number, permission = false): { tasks: TaskView[]; runs: Record<string, RunRecord[]> } {
  const at = (h: number, m: number, plusDays = 0) => {
    const d = new Date(now)
    d.setHours(h, m, 0, 0)
    return d.getTime() + plusDays * DAY
  }
  const base = { agent: 'claude' as AgentId, enabled: true, notifyDone: true, projectId: 'p-default', lastDue: null, runId: null }
  const inbox: RunRecord = {
    id: 'r-inbox-1',
    taskId: 't-inbox',
    trigger: 'scheduled',
    startedAt: now - 3 * 3_600_000,
    endedAt: now - 3 * 3_600_000 + 90_000,
    outcome: permission
      ? {
          status: 'needs_you',
          kind: 'permission',
          identity: '',
          site: null,
          note: 'Claude wants to run: ls ~/Downloads/linkedin-export | wc -l',
          permission: { id: 'perm-task-1', tool: 'Bash', input: { command: 'ls ~/Downloads/linkedin-export | wc -l', description: 'Count the exported message files' } },
        }
      : { status: 'needs_you', kind: 'login', identity: 'Work', site: 'linkedin.com' },
    summary: null,
    agentSession: 'sess-inbox',
    costUsd: 0.12,
  }
  const orders: RunRecord = {
    id: 'r-orders-1',
    taskId: 't-orders',
    trigger: 'scheduled',
    startedAt: now - 20 * 3_600_000,
    endedAt: now - 20 * 3_600_000 + 140_000,
    outcome: { status: 'done' },
    summary: 'Both open orders are on track. The desk ships Thursday and the lamp arrived yesterday.',
    agentSession: 'sess-orders',
    costUsd: 0.21,
  }
  const tasks: TaskView[] = [
    {
      ...base,
      id: 't-inbox',
      name: 'Check LinkedIn messages',
      prompt: 'Open LinkedIn in the Work profile and summarize new messages from recruiters.',
      scope: { kind: 'identities', ids: ['i-work'] },
      schedule: { kind: 'daily', at: '09:00' },
      createdAt: now - 12 * DAY,
      scheduleText: 'Every day at 9:00 AM',
      scheduleWhen: 'every day at 9:00 AM',
      nextDue: at(9, 0, at(9, 0) > now ? 0 : 1),
      status: 'needs_you',
      lastRun: inbox,
    },
    {
      ...base,
      id: 't-orders',
      name: 'Order status',
      prompt: 'Check the status of my open orders in Shop and tell me anything that is late.',
      scope: { kind: 'identities', ids: ['i-shop'] },
      schedule: { kind: 'weekly', days: [1, 3, 5], at: '08:30' },
      createdAt: now - 20 * DAY,
      scheduleText: 'Mondays, Wednesdays and Fridays at 8:30 AM',
      scheduleWhen: 'Mondays, Wednesdays and Fridays at 8:30 AM',
      nextDue: now + 2 * DAY,
      status: 'done',
      lastRun: orders,
    },
    {
      ...base,
      id: 't-bills',
      name: 'Pay-day reminder check',
      prompt: 'Look at my Personal profile bank page and list bills due this week.',
      scope: { kind: 'identities', ids: ['i-personal'] },
      schedule: { kind: 'manual' },
      createdAt: now - 3 * DAY,
      scheduleText: 'Only when you run it',
      scheduleWhen: 'only when you run it',
      nextDue: null,
      status: 'idle',
      lastRun: null,
    },
  ]
  return { tasks, runs: { 't-inbox': [inbox], 't-orders': [orders], 't-bills': [] } }
}

export interface MockControl {
  scenario: Scenario
  /** Chat screen sends this prompt on mount (screenshots). */
  autoplay?: string
  /** The chat's starting scope instead of all identities (scenario chat-scope). */
  scope?: ChatScope
}

/** The UI text in lang, as the shell would send it (the catalog loads lazily: the i18n runtime imports the bridge). */
async function mockT(lang: Lang): Promise<T> {
  const { loadCatalog } = await import('../i18n')
  const cat = await loadCatalog(lang)
  return (key, vars) => translate(cat, en, key, vars)
}

export function mockApi(): Api & { mock: MockControl } {
  const params = new URLSearchParams(location.search)
  const scenario = (params.get('scenario') as Scenario) || 'chat-empty'
  const now = Date.now()
  const listeners = new Map<string, Set<(p: unknown) => void>>()
  const plans = new Map<string, ConnectPlan>()
  const emit = <E extends keyof Events>(e: E, p: Events[E]) => listeners.get(e)?.forEach((cb) => cb(p))
  if (scenario === 'signin-link') setTimeout(() => emit('bw://signin-confirm', SIGNED_IN.state === 'in' ? SIGNED_IN.account : (null as never)), 500)
  const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))
  // ?lang=<code> picks the language (as if chosen in Settings); without it, "system" resolves to English
  const langParam = params.get('lang')
  let language: I18nState = isLang(langParam) ? { setting: langParam, lang: langParam } : { setting: 'system', lang: 'en' }
  const fast = params.has('fast') || scenario.startsWith('chat-') || scenario === 'chat' || scenario === 'permission' || scenario === 'download'

  const signedOutScenario = scenario.startsWith('signin') || scenario === 'signed-out' || scenario === 'settings-signed-out' || scenario === 'toast-signin'
  let account: AccountState = signedOutScenario ? { state: 'out' } : SIGNED_IN
  // signin: an agent waits to open a browser; signin-error: the person clicked Open
  let signInPrompt: 'agent' | 'person' | null = scenario === 'signin' || scenario === 'toast-signin' ? 'agent' : scenario === 'signin-error' ? 'person' : null
  const signInWaiters: ((ok: boolean) => void)[] = []
  let personWaits = scenario === 'signin-error'
  const endSignIn = (ok: boolean) => {
    signInPrompt = null
    personWaits = false
    signInWaiters.splice(0).forEach((w) => w(ok))
  }
  const world = browserWorld(now)
  const browserScenario = scenario === 'browsers' || scenario.startsWith('identity')
  let ids: IdentityView[] =
    scenario === 'identities-empty' || scenario === 'browsers-none' || scenario.startsWith('onboarding')
      ? []
      : browserScenario
        ? world.ids
        : scenario === 'browsers-empty' || scenario === 'browsers-error' || signedOutScenario
          ? identities(now).map((i) => ({ ...i, status: i.status === 'working' ? 'idle' : i.status, sessionId: null, agent: null, running: false }))
          : identities(now)
  // ?profiles=1000 adds generated profiles, to see how long lists behave
  const extra = Math.min(5000, Number(params.get('profiles')) || 0)
  const REGIONS = ['US', 'UK', 'DE', 'JP', 'BR']
  for (let n = 1; n <= extra; n++) {
    ids.push({ id: `i-gen-${n}`, name: `Store ${REGIONS[n % 5]} ${n}`, createdAt: now - n * 60000, lastUsedAt: n % 3 ? now - n * 3600000 : null, groups: [`Region ${REGIONS[n % 5]}`], tone: (n % 3) as 0 | 1 | 2, status: 'idle' })
  }
  // the update scenarios that ask before restarting keep one browser open
  const updateBusy = scenario === 'settings-update-downloading' || scenario === 'settings-update-ready'
  if (updateBusy) ids = world.ids
  let browsers: BrowserView[] = browserScenario ? world.browsers : updateBusy ? world.browsers.slice(0, 1) : []
  const proxies = new Map<string, ProxyView>([['i-personal', { scheme: 'http', host: 'proxy.lisbon.example', port: 8080, username: 'lisbon-7', hasPassword: true }]])
  // kept apart like the keychain; detail() only ever says whether one is saved
  const proxyPasswords = new Map<string, string>([['i-personal', 'saved-password']])
  const startUrls = new Map<string, string>([['i-work', 'https://mail.larkmail.example/inbox']])
  const cleared = new Set<string>()
  const devices = new Map<string, Device>([['i-personal', 'windows']])
  // the browser engine: what is installed, what the server offers, the download in progress
  const firstRun = scenario === 'onboarding-engine' || scenario === 'onboarding-engine-failed' || scenario === 'identities-engine'
  const enginePath = (v: string) => `/Users/you/Library/Application Support/Burrowser/kernels/${v}/Chromium.app/Contents/MacOS/Chromium`
  let kernel: KernelStatus =
    scenario === 'settings-engine-missing' || firstRun
      ? { found: false, path: null, version: null, supportsPresence: null, source: 'managed' as const }
      : { found: true, version: '158.0.8127.37', path: enginePath('158.0.8127.37-b2'), supportsPresence: true, source: 'managed' as const }
  const offered: KernelRelease[] = [
    { id: '159.0.8190.4-b1', version: '159.0.8190.4', label: 'Chrome 159', installed: false },
    { id: '158.0.8127.37-b2', version: '158.0.8127.37', label: 'Chrome 158', installed: false },
    { id: '158.0.8098.12-b1', version: '158.0.8098.12', label: 'Chrome 158', installed: false },
    { id: '158.0.8061.3-b1', version: '158.0.8061.3', label: 'Chrome 158', installed: false },
  ]
  const mkInstalled = (r: KernelRelease, size: number, patch: Partial<KernelInstalled> = {}): KernelInstalled => ({
    id: r.id, version: r.version, label: r.label, sizeBytes: size, active: false, pending: false, pinned: false, previous: false, inUse: false, ...patch,
  })
  let installedK: KernelInstalled[] =
    firstRun || scenario === 'settings-engine-missing'
      ? []
      : [mkInstalled(offered[1], 512_400_000, { active: true }), mkInstalled(offered[2], 509_800_000, { previous: true })]
  if (scenario === 'settings-engine-update') installedK = [...installedK.slice(0, 1), mkInstalled(offered[2], 509_800_000, { pinned: true, pending: true })]
  let autoUpdate = true
  let lastCheckedAt: number | null = firstRun ? null : now - 3 * 3_600_000
  const MB = 1_000_000
  const ENGINE_FAIL = "Burrowser couldn't reach the download server. Check your internet connection, then try again."
  let download: KernelDownload | null =
    scenario === 'onboarding-engine' || scenario === 'identities-engine'
      ? { first: true, version: null, received: 205 * MB, total: 540 * MB, error: null }
      : scenario === 'onboarding-engine-failed'
        ? { first: true, version: null, received: 96 * MB, total: 540 * MB, error: ENGINE_FAIL }
        : scenario === 'settings-engine-update'
          ? { first: false, version: '159.0.8190.4', received: 344 * MB, total: 538 * MB, error: null }
          : null
  const catalogView = (): KernelCatalog => {
    const inUse = browsers.length > 0
    const list = installedK.map((k) => ({ ...k, inUse: k.active && inUse }))
    return {
      managed: true,
      active: list.find((k) => k.active)?.id ?? null,
      lastCheckedAt,
      autoUpdate,
      pinned: list.find((k) => k.pinned)?.id ?? null,
      installed: list,
      available: offered.map((r) => ({ ...r, installed: list.some((k) => k.id === r.id) })),
      catalogError: null,
      download,
      lastFallback: null,
    }
  }
  /** Streams a download of `r` like the shell: progress about 4 times a second, then done. */
  const runDownload = (r: KernelRelease, first: boolean, then: (k: KernelInstalled) => void) =>
    new Promise<void>((resolve) => {
      const total = r.id.startsWith('159') ? 538 * MB : 540 * MB
      const start = download && !download.error && download.first === first ? download.received : 0
      download = { first, version: first ? null : r.version, received: start, total, error: null }
      emit('bw://kernel', { kind: 'progress', download })
      const step = fast ? 90 * MB : first ? 6 * MB : 24 * MB
      const timer = setInterval(() => {
        if (!download) return
        const received = Math.min(total, download.received + step)
        download = { ...download, received }
        emit('bw://kernel', { kind: 'progress', download })
        if (received < total) return
        clearInterval(timer)
        const k = mkInstalled(r, total - 28 * MB)
        installedK = [k, ...installedK.filter((x) => x.id !== k.id)]
        then(k)
        if (first) kernel = { found: true, version: r.version, path: enginePath(r.id), supportsPresence: null, source: 'managed' }
        download = null
        lastCheckedAt = Date.now()
        emit('bw://kernel', { kind: 'done', version: r.version })
        push()
        resolve()
      }, fast ? 20 : 250)
    })
  const activate = (k: KernelInstalled) => (installedK = installedK.map((x) => (x.id === k.id ? { ...x, active: true } : x)))
  // the first-run download goes on by itself, like the shell's check at start
  if (download && !download.error) {
    const d = download
    setTimeout(() => void runDownload(d.first ? offered[1] : offered[0], d.first, d.first ? activate : (k) => (installedK = installedK.map((x) => (x.id === k.id ? { ...x, pending: false } : x)))), 0)
  }
  // Burrowser's own update
  const NEXT = '0.2.0'
  const UPDATE_MB = 96 * MB
  let appUpdate: AppUpdateView = {
    currentVersion: '0.1.0',
    status:
      scenario === 'settings-update-off'
        ? { state: 'off' }
        : scenario === 'settings-update-downloading'
          ? { state: 'downloading', version: NEXT, received: 31 * MB, total: UPDATE_MB }
          : scenario === 'settings-update-ready'
            ? { state: 'ready', version: NEXT }
            : scenario === 'settings-update-available' || scenario === 'settings-update-manual' || scenario === 'update-required'
              ? { state: 'available', version: NEXT, notes: 'Profiles open faster, and sign-in waits survive a restart.' }
              : { state: 'upToDate' },
    installKind: scenario === 'settings-update-manual' ? 'manual' : 'self',
    autoDownload: scenario !== 'settings-update-available' && scenario !== 'update-required',
    lastCheckedAt: scenario === 'settings-update-off' ? null : now - 2 * 3_600_000,
    downloadUrl: 'https://burrowser.com/mac',
    required: scenario === 'update-required' ? { minSupported: NEXT, latest: NEXT } : null,
  }
  const setUpdate = (patch: Partial<AppUpdateView>) => {
    appUpdate = { ...appUpdate, ...patch }
    emit('bw://app-update', appUpdate)
  }
  /** Streams the update download like the shell: progress about 4 times a second, then ready. */
  const runUpdateDownload = () =>
    new Promise<void>((resolve) => {
      const s = appUpdate.status
      let received = s.state === 'downloading' ? s.received : 0
      setUpdate({ status: { state: 'downloading', version: NEXT, received, total: UPDATE_MB } })
      const timer = setInterval(() => {
        received = Math.min(UPDATE_MB, received + (fast ? 40 * MB : 4 * MB))
        if (received < UPDATE_MB) return setUpdate({ status: { state: 'downloading', version: NEXT, received, total: UPDATE_MB } })
        clearInterval(timer)
        setUpdate({ status: { state: 'ready', version: NEXT } })
        resolve()
      }, fast ? 20 : 250)
    })
  let updateRun: Promise<void> | null = appUpdate.status.state === 'downloading' ? runUpdateDownload() : null
  const syncIds = () => {
    ids = ids.map((i) => {
      const b = browsers.find((x) => x.identityId === i.id)
      if (!b) return i.running ? { ...i, running: false, sessionId: null, status: i.status === 'stopped' ? 'stopped' : 'idle', agent: null } : i
      const status = b.status === 'needs' ? 'needs' : b.status === 'tucked' && !b.agent ? 'idle' : 'working'
      return { ...i, running: true, sessionId: b.sessionId, status, agent: b.agent ?? i.agent, lastUsedAt: Date.now() }
    })
  }
  const detail = (id: string): IdentityDetail => {
    const i = ids.find((x) => x.id === id)
    if (!i) throw { code: 'unknown_identity', message: 'That profile no longer exists.' }
    const running = browsers.some((b) => b.identityId === id)
    const sites = running && !cleared.has(id)
      ? [
          { site: 'larkmail.example', cookieCount: 14, lastSeen: Date.now() - 3 * MIN },
          { site: 'github.com', cookieCount: 22, lastSeen: Date.now() - 2 * 3_600_000 },
          { site: 'linkedin.com', cookieCount: 31, lastSeen: Date.now() - 26 * 3_600_000 },
          { site: 'notebook.example', cookieCount: 9, lastSeen: Date.now() - 4 * 86_400_000 },
        ]
      : []
    return {
      id: i.id,
      name: i.name,
      createdAt: i.createdAt,
      lastUsedAt: i.lastUsedAt,
      groups: i.groups ?? [],
      tone: i.tone,
      persona: personaFor(proxies.get(id), devices.get(id)),
      proxy: proxies.get(id) ?? null,
      startUrl: startUrls.get(id) ?? null,
      diskBytes: cleared.has(id) ? 6_400_000 : id === 'i-work' ? 412_000_000 : 186_000_000,
      signedInSites: sites,
      sitesKnown: running,
    }
  }
  let agentList = agents(scenario === 'onboarding-none')
  let handoff: HandoffView | null =
    scenario === 'toast'
      ? {
          sessionId: 's-work',
          identity: 'Work',
          agent: 'Claude Code',
          kind: 'login',
          host: 'linkedin.com',
          title: 'Sign in to linkedin.com',
          text: 'Claude Code is waiting on you. Sign in in the window, then hand it back.',
          notifyTitle: 'Claude Code needs you to sign in',
          notifyBody: 'linkedin.com asked you to sign in. Your agent is waiting.',
          primary: 'Open the window',
          opened: false,
        }
      : null
  if (browserScenario)
    handoff = {
      sessionId: 's-shop',
      identity: 'Shop',
      agent: 'Codex',
      kind: 'payment',
      host: 'fernway.example',
      title: 'Confirm the payment on fernway.example',
      text: 'Codex is waiting on you. Check the order and pay in the window, then hand it back.',
      notifyTitle: 'Codex needs you to confirm a payment',
      notifyBody: 'fernway.example is asking for payment. Your agent is waiting.',
      primary: 'Open the window',
      opened: false,
    }
  let queued = scenario === 'toast' ? 1 : 0
  // permission requests waiting in conversations (scenario permission)
  let approvals = 0
  let releaseHuman: (() => void) | null = null
  // the shell's debug-build default (account::DEFAULT_SERVER)
  const defaultServer = 'http://127.0.0.1:8787'
  let server = defaultServer

  const signInView: HandoffView = {
    sessionId: '',
    identity: '',
    agent: 'Your agent',
    kind: 'signin',
    host: '',
    title: 'Sign in to Burrowser',
    text: 'Sign in to Burrowser so your agent can open a browser.',
    notifyTitle: 'Sign in to Burrowser',
    notifyBody: 'Sign in to Burrowser so your agent can open a browser.',
    primary: 'Sign in',
    opened: false,
  }
  const current = () => handoff ?? (signInPrompt === 'agent' ? signInView : null)

  const snap = (): AppSnapshot => ({
    version: '0.1.0',
    engine: scenario === 'engine-down' ? 'unavailable' : 'preview',
    engineError: scenario === 'engine-down' ? 'port 47800 is already in use by another program' : null,
    mcpUrl: 'http://127.0.0.1:47800/mcp',
    mcpListening: false,
    sessions: browsers.length,
    handoff: current(),
    queued,
    license: account.state === 'in' ? 'account' : 'none',
    serverUrl: server,
    defaultServerUrl: defaultServer,
    onboarded: !scenario.startsWith('onboarding'),
    trayStatus: current() ? 'Burrowser needs you' : 'Burrowser: all quiet',
    signIn: signInPrompt,
    signInPerson: personWaits,
    kernelDownload: download,
    approvals,
  })
  let cloud: CloudProfile[] = [{ syncId: 'c-archive', name: 'Client archive', size: 18_400_000, uploadedAt: new Date(Date.now() - 26 * 3600_000).toISOString() }]
  const syncs = new Map<string, SyncStatus>()
  if (scenario === 'sync-conflict' && ids[0]) {
    syncs.set(ids[0].id, { state: 'conflict', syncedAt: Date.now() - 3 * 3600_000 })
    ids = ids.map((i, n) => (n === 0 ? { ...i, sync: 'conflict' } : i))
  } else {
    // the first profiles show the states a paid account sees
    const states = ['synced', 'pending', 'syncing'] as const
    ids = ids.map((i, n) => (states[n] ? { ...i, sync: states[n] } : i))
    for (const i of ids) if (i.sync) syncs.set(i.id, { state: i.sync, syncedAt: Date.now() - 20 * 60_000 })
  }
  const setSync = async (id: string, s: SyncStatus): Promise<SyncStatus> => {
    await wait(500)
    syncs.set(id, s)
    ids = ids.map((i) => (i.id === id ? { ...i, sync: s.state } : i))
    push()
    emit('bw://sync', { id })
    return s
  }
  const push = () => {
    syncIds()
    emit('bw://state', snap())
    emit('bw://identities', ids)
    emit('bw://browsers', browsers)
  }
  const setStatus = (name: string, patch: Partial<IdentityView>) => {
    ids = ids.map((i) => (i.name === name ? { ...i, ...patch } : i))
  }

  const fail = (code: string, message: string) => Promise.reject({ code, message })
  // live views of the chat panel: sample frames about 3 times a second
  const liveViews = new Map<string, ReturnType<typeof setInterval>>()
  let liveSeq = 0
  // chat-live-paused: the last paint of each hidden window
  const lastPaint = new Map<string, string>()
  const stopLive = (id: string) => {
    const t = liveViews.get(id)
    if (t !== undefined) clearInterval(t)
    return liveViews.delete(id)
  }
  const loading = scenario === 'loading'

  const seeded = scenario === 'tasks-empty' ? { tasks: [] as TaskView[], runs: {} as Record<string, RunRecord[]> } : mockTasks(now, scenario === 'task-permission')
  let taskList: TaskView[] = seeded.tasks
  const taskRuns: Record<string, RunRecord[]> = seeded.runs
  const setTask = (id: string, patch: Partial<TaskView> & { status?: TaskStatus }) => {
    taskList = taskList.map((t) => (t.id === id ? { ...t, ...patch } : t))
    emit('bw://tasks', { taskId: id })
  }
  const taskProblem = (i: TaskInput): string | null => {
    if (!i.name.trim()) return 'Give the task a name.'
    if (!i.prompt.trim()) return 'Write what the agent should do.'
    if (i.schedule.kind === 'weekly' && i.schedule.days.length === 0) return 'Pick at least one day.'
    if (i.schedule.kind === 'everyHours' && ![1, 2, 3, 4, 6, 8, 12].includes(i.schedule.hours)) return 'Pick how often it runs.'
    return null
  }
  const taskFromInput = (id: string, i: TaskInput, createdAt: number, lastDue: number | null): TaskView => ({
    id,
    name: i.name.trim(),
    prompt: i.prompt.trim(),
    agent: i.agentId,
    scope: i.scope,
    schedule: i.schedule,
    enabled: i.enabled,
    notifyDone: i.notifyDone,
    projectId: i.projectId || 'p-default',
    createdAt,
    lastDue,
    scheduleText: scheduleText(i.schedule),
    scheduleWhen: scheduleText(i.schedule, true),
    nextDue: i.enabled && i.schedule.kind !== 'manual' ? Date.now() + DAY : null,
    status: 'idle',
    lastRun: null,
    runId: null,
  })
  let projectList: ProjectView[] = [
    { id: 'p-default', name: 'Burrowser', path: '/Users/demo/Burrowser', createdAt: now - 30 * DAY, isDefault: true, missing: false },
    { id: 'p-game2', name: 'game2', path: '/Users/demo/game2', createdAt: now - 7 * DAY, isDefault: false, missing: scenario === 'project-missing' },
  ]
  const projectsChanged = () => emit('bw://projects', undefined)
  const projectById = (id: string) => {
    const p = projectList.find((x) => x.id === id)
    if (!p) throw { code: 'not_found', message: 'That project does not exist.' }
    return p
  }
  const pathTaken = (path: string, except?: string) => {
    if (projectList.some((p) => p.path === path && p.id !== except)) throw { code: 'already_added', message: 'That folder is already a project.' }
  }
  const patchProject = (id: string, patch: Partial<ProjectView>) => {
    const next = { ...projectById(id), ...patch }
    projectList = projectList.map((p) => (p.id === id ? next : p))
    projectsChanged()
    return next
  }
  const never = <T,>() => new Promise<T>(() => {})

  // scenario permission: permission requests waiting for the person, by request id
  const asks = new Map<string, { runId: string; settle: (how: 'allowed' | 'declined' | 'stopped') => void }>()
  const askPermission = async (runId: string, step: number) => {
    const say = (event: ChatEvent) => emit('bw://chat', { runId, event })
    const command = 'ls ~/Documents | wc -l'
    say({ type: 'init', sessionId: 'sess-perm', model: 'claude', mcpOk: true })
    await wait(step)
    say({ type: 'text', id: 'perm-t1', text: "I'll count the files in your Documents folder." })
    await wait(step)
    say({ type: 'tool', id: 'perm-bash', name: 'Bash', input: { command, description: 'Count files in Documents' } })
    const id = `perm-${runId}`
    const how = await new Promise<'allowed' | 'declined' | 'stopped'>((settle) => {
      asks.set(id, { runId, settle })
      approvals += 1
      say({ type: 'permission', id, tool: 'Bash', input: { command, description: 'Count files in Documents' } })
      push()
    })
    asks.delete(id)
    approvals -= 1
    push()
    say({ type: 'permission_answered', id, allowed: how === 'allowed', reason: how === 'allowed' ? undefined : how })
    if (how === 'stopped') {
      say({ type: 'tool_result', id: 'perm-bash', ok: false, output: 'Stopped.' })
      say({ type: 'done', ok: false, error: 'Stopped' })
      return
    }
    await wait(step)
    if (how === 'allowed') {
      say({ type: 'tool_result', id: 'perm-bash', ok: true, output: '42' })
      say({ type: 'text', id: 'perm-t2', text: 'There are 42 files in your Documents folder.' })
    } else {
      say({ type: 'tool_result', id: 'perm-bash', ok: false, output: 'The person declined this.' })
      say({ type: 'text', id: 'perm-t2', text: "OK, I won't look outside the project. Copy the files into it if you want me to count them." })
    }
    say({ type: 'done', ok: true, durationMs: 4200, sessionId: 'sess-perm' })
  }

  // scenario download: the agent clicks a download link; the file lands in the project's downloads/
  const downloadInvoice = async (runId: string, project: ProjectView, step: number) => {
    const say = (event: ChatEvent) => emit('bw://chat', { runId, event })
    say({ type: 'init', sessionId: 'sess-dl', model: 'claude', mcpOk: true })
    await wait(step)
    say({ type: 'text', id: 'dl-t1', text: "I'll open the shop and download your latest invoice." })
    say({ type: 'tool', id: 'dl-open', name: 'mcp__burrowser__open_profile', input: { profile: 'Shop' } })
    await wait(step)
    say({ type: 'tool_result', id: 'dl-open', ok: true, output: '{"sessionId":"s-shop","profile":"Shop"}' })
    say({ type: 'tool', id: 'dl-click', name: 'mcp__burrowser__click', input: { sessionId: 's-shop', selector: 'a.invoice-download' } })
    await wait(step)
    say({ type: 'tool_result', id: 'dl-click', ok: true, output: '{"url":"https://shop.example/orders","title":"Orders"}' })
    await wait(step)
    say({ type: 'download', path: `${project.path}/downloads/Invoice 2026-11 r\u00e9sum\u00e9.pdf` })
    say({ type: 'text', id: 'dl-t2', text: 'Your November invoice is in the project\'s downloads folder.' })
    say({ type: 'done', ok: true, durationMs: 3100, sessionId: 'sess-dl' })
  }

  const api: Api & { mock: MockControl } = {
    mock: {
      scenario,
      autoplay: ['chat', 'chat-running', 'chat-done', 'chat-error', 'chat-live', 'chat-live-paused'].includes(scenario)
        ? DEMO_PROMPT
        : scenario === 'permission'
          ? PERMISSION_PROMPT
          : scenario === 'download'
            ? DOWNLOAD_PROMPT
            : undefined,
      scope: scenario === 'chat-scope' ? { kind: 'group', name: 'Home' } : undefined,
    },
    appState: async () => (loading ? never() : snap()),
    engineRetry: async () => {
      await wait(600)
    },
    accountGet: async () => (loading ? never() : account),
    signIn: async (key) => {
      await wait(500)
      if (!key.trim().startsWith('bk_live_')) return fail('invalid_key', 'Burrowser did not accept that key. Copy it again from your dashboard.')
      account = SIGNED_IN
      emit('bw://account', account)
      endSignIn(true)
      push()
      return account
    },
    signInDismiss: async () => {
      endSignIn(false)
      push()
    },
    signOut: async () => {
      account = { state: 'out' }
      emit('bw://account', account)
      return account
    },
    setServer: async (url) => {
      if (!/^https?:\/\/[^/]+/.test(url.trim())) return fail('invalid_params', 'Use a full address that starts with http:// or https://')
      server = url.trim().replace(/\/$/, '')
      push()
      return snap()
    },
    onboardingDone: async () => {},
    identities: async () => {
      if (scenario === 'identities-error') {
        await wait(200)
        return fail('core', 'Burrowser could not read your profiles folder (~/.burrowser/profiles). Check that the disk is connected, then try again.')
      }
      await wait(scenario === 'identities' ? 50 : 200)
      return ids
    },
    createIdentity: async ({ name, device, proxy, startUrl, groups }) => {
      // like the core: every setting is checked first, nothing is created when one is refused
      const n = name.trim()
      if (!n) return fail('core', 'Give the profile a name.')
      if (ids.some((i) => i.name.toLowerCase() === n.toLowerCase())) return fail('core', `You already have a profile called ${n}.`)
      if (proxy && /\.invalid$/i.test(proxy.host)) return fail('invalid_proxy', `Burrowser can't use ${proxy.host} as a proxy host. Check the address and try again.`)
      if (proxy?.password && !proxy.username) return fail('invalid_input', 'enter the proxy user name that goes with the password')
      const u = startUrl?.trim()
      if (u && !/^https?:\/\/[^/\s]+/.test(u)) return fail('invalid_url', 'Use a web address that starts with https:// or http://.')
      const clean: string[] = []
      for (const g of (groups ?? []).map((x) => x.trim()).filter(Boolean)) {
        if (g.length > 40) return fail('invalid_input', 'group names are 1-40 characters without line breaks')
        if (!clean.some((c) => c.toLowerCase() === g.toLowerCase())) clean.push(g)
      }
      const id = `i-${Date.now()}`
      if (proxy) {
        const username = proxy.username || null
        if (username && proxy.password) proxyPasswords.set(id, proxy.password)
        proxies.set(id, { scheme: proxy.scheme, host: proxy.host, port: proxy.port, username, hasPassword: !!username && proxyPasswords.has(id) })
      }
      if (u) startUrls.set(id, u)
      if (device && device !== 'host') devices.set(id, device)
      ids = [...ids, { id, name: n, groups: clean, createdAt: Date.now(), tone: (ids.length % 3) as 0 | 1 | 2, status: 'idle' }]
      push()
      return ids
    },
    identitiesImport: async (paths) => {
      const imported: IdentityView[] = []
      const failed: { file: string; message: string }[] = []
      for (const path of paths) {
        const file = path.split(/[\\/]/).pop() ?? path
        if (!/\.fpprofile$/i.test(file)) {
          failed.push({ file, message: 'This is not a profile file.' })
          continue
        }
        const name = file.replace(/\.[^.]+$/, '')
        const view: IdentityView = { id: `i-${Date.now()}-${ids.length}`, name, groups: [], createdAt: Date.now(), tone: (ids.length % 3) as 0 | 1 | 2, status: 'idle' }
        ids = [...ids, view]
        imported.push(view)
      }
      if (imported.length) push()
      return { imported, failed, identities: ids }
    },
    identityExport: async () => {
      await wait(400)
    },
    pickSavePath: async (name) => `~/Desktop/${name}`,
    syncStatus: async (id) => syncs.get(id) ?? { state: 'off' },
    syncEnable: (id) => setSync(id, { state: 'synced', syncedAt: Date.now() }),
    syncDisable: (id) => setSync(id, { state: 'off' }),
    syncNow: (id) => setSync(id, { state: 'synced', syncedAt: Date.now() }),
    syncResolve: (id) => setSync(id, { state: 'synced', syncedAt: Date.now() }),
    cloudProfiles: async () => cloud,
    cloudAdd: async (syncId) => {
      await wait(500)
      const p = cloud.find((c) => c.syncId === syncId)
      if (!p) return fail('sync', 'This profile is no longer in the cloud.')
      const id = `i-${syncId}`
      cloud = cloud.map((c) => (c === p ? { ...c, localId: id } : c))
      syncs.set(id, { state: 'synced', syncedAt: Date.now() })
      ids = [...ids, { id, name: p.name, groups: [], createdAt: Date.now(), tone: (ids.length % 3) as 0 | 1 | 2, status: 'idle', sync: 'synced' }]
      push()
      return ids
    },
    cloudRemove: async (syncId) => {
      cloud = cloud.filter((c) => c.syncId !== syncId)
    },
    renameIdentity: async (id, name) => {
      ids = ids.map((i) => (i.id === id ? { ...i, name: name.trim() } : i))
      push()
      return ids
    },
    deleteIdentity: async (id, cloudCopy) => {
      const target = ids.find((i) => i.id === id)
      if (target?.sessionId || browsers.some((b) => b.identityId === id)) return fail('core', `${target?.name ?? "This profile"} has a browser open. Close it before deleting the profile.`)
      ids = ids.filter((i) => i.id !== id)
      cloud = cloudCopy ? cloud.filter((c) => c.localId !== id) : cloud.map((c) => (c.localId === id ? { ...c, localId: undefined } : c))
      push()
      return ids
    },
    detectAgents: async () => {
      await wait(scenario === 'agents' ? 80 : 700)
      return agentList
    },
    planConnect: async (id) => {
      const full = fullPlan(id)
      plans.set(full.id, full)
      return maskPlan(full)
    },
    revealPlan: async (planId) => {
      const p = plans.get(planId)
      if (!p) throw { code: 'preview_stale', message: 'This preview is out of date. Review it again and connect.' }
      return p
    },
    confirmLink: async (accept) => {
      if (accept) {
        account = SIGNED_IN
        emit('bw://account', account)
        endSignIn(true)
        push()
      }
      return account
    },
    mcpConfigReveal: async () => MCP_CONFIG,
    mcpConfigCopy: async () => {
      await navigator.clipboard.writeText(MCP_CONFIG)
    },
    connect: async (id) => {
      await wait(600)
      agentList = agentList.map((a) => (a.id === id ? { ...a, connected: true } : a))
      return agentList.find((a) => a.id === id)!
    },
    chatSend: async ({ agentId, scope, projectId, prompt }) => {
      // like the shell: the project must exist and its folder must be there
      const project = projectList.find((p) => p.id === projectId)
      if (!project) return fail('not_found', 'That project does not exist.')
      if (project.missing) return fail('project_missing', `The folder ${project.path} is gone. Move it back or point the project to a new folder.`)
      // like the shell: no chat while a task run holds the browsers
      const busyTask = taskList.find((t) => t.status === 'running')
      if (busyTask) return fail('task_running', `${busyTask.name} is running. Wait for it to finish, or stop it on the Tasks page.`)
      // like the shell: the scope is resolved when the run starts; an empty one sends nothing
      const allowed = resolveScope(scope, ids)
      const problem = scopeProblem(scope, ids)
      if (problem) return fail('empty_scope', problem)
      const runId = `run-${Date.now()}`
      // the recording opens Work; a conversation that may not use it opens the first it may
      const identity = (allowed.find((i) => i.name === 'Work') ?? allowed[0]).name
      // every agent replays the recorded Claude Code session
      const agentName = agentList.find((a) => a.id === agentId)?.name ?? 'Claude Code'
      void (async () => {
        const step = fast ? 70 : 650
        await wait(step)
        if (scenario === 'permission') {
          await askPermission(runId, step)
          return
        }
        if (scenario === 'download') {
          await downloadInvoice(runId, project, step)
          return
        }
        if (scenario === 'chat-error') {
          emit('bw://chat', { runId, event: INBOX[0] })
          await wait(step)
          emit('bw://chat', {
            runId,
            event: { type: 'done', ok: false, error: 'Claude Code is not signed in. Open Terminal, run claude once to sign in, then try again.' },
          })
          setStatus(identity, { status: 'idle', agent: null })
          push()
          return
        }
        let sid: string | null = null
        const openBrowser = (name: string) => {
          const i = ids.find((x) => x.name === name)
          if (!i) return null
          const id = i.id === 'i-work' ? 's-work' : `s-${i.id}`
          browsers = browsers.some((b) => b.sessionId === id)
            ? browsers.map((b) =>
                b.sessionId === id
                  ? { ...b, agent: agentName, runIds: [...(b.runIds ?? []), runId], status: b.status === 'needs' ? 'needs' : b.shown ? 'open' : 'working' }
                  : b,
              )
            : [
                ...browsers,
                {
                  sessionId: id, identityId: i.id, identityName: i.name, tone: i.tone, status: 'working', shown: false,
                  url: 'about:blank', host: null, title: null, openedBy: { kind: 'agent', name: 'claude-code' }, agent: agentName, startedAt: Date.now(), runIds: [runId],
                },
              ]
          return id
        }
        const pageTo = (id: string, url: string, title: string) => {
          browsers = browsers.map((b) => (b.sessionId === id ? { ...b, url, host: new URL(url).hostname, title } : b))
          push()
        }
        const results = (e: ChatEvent) => {
          // a tool result that names the page moves the browser there
          if (e.type !== 'tool_result' || !sid || !e.output) return
          try {
            const v = JSON.parse(e.output)
            if (typeof v.url === 'string' && /^https?:/.test(v.url)) pageTo(sid, v.url, String(v.title ?? ''))
          } catch {
            // not JSON
          }
        }
        for (const event of INBOX) {
          // only the identity the agent opens shows it, not the whole scope
          if (event.type === 'tool' && /open_profile$/.test(event.name)) {
            syncIds()
            setStatus(identity, { status: 'working', agent: agentName, lastUsedAt: Date.now() })
            sid = openBrowser(identity)
            push()
          }
          if (event.type === 'tool' && /click$/.test(event.name) && (scenario === 'chat-running' || scenario === 'chat-live' || scenario === 'chat-live-paused')) {
            emit('bw://chat', { runId, event })
            if (scenario === 'chat-live' || scenario === 'chat-live-paused') {
              // the run goes on in a second identity: the panel follows it and offers both
              await wait(step)
              emit('bw://chat', { runId, event: { type: 'tool_result', id: event.id, ok: true, output: '{"url":"https://www.linkedin.com/messaging/","title":"Messaging | LinkedIn"}' } })
              if (scenario === 'chat-live-paused') {
                // the page moved on, but the hidden window keeps showing its last paint
                await wait(3000)
                emit('bw://chat', { runId, event: { type: 'tool', id: 'paused-nav', name: 'mcp__burrowser__navigate', input: { sessionId: sid, url: 'https://www.linkedin.com/messaging/' } } })
                await wait(step)
                if (sid) pageTo(sid, 'https://www.linkedin.com/messaging/', 'Messaging | LinkedIn')
                emit('bw://chat', { runId, event: { type: 'tool_result', id: 'paused-nav', ok: true, output: '{"url":"https://www.linkedin.com/messaging/","title":"Messaging | LinkedIn"}' } })
                emit('bw://chat', { runId, event: { type: 'text', id: 'live-1', text: 'Reading the older messages now.' } })
                return
              }
              emit('bw://chat', { runId, event: { type: 'text', id: 'live-1', text: "While LinkedIn loads the older messages, I'll check the desk order in Shop." } })
              const shop = ids.find((i) => i.name === 'Shop')
              if (shop) {
                emit('bw://chat', { runId, event: { type: 'tool', id: 'live-open', name: 'mcp__burrowser__open_profile', input: { profile: 'Shop' } } })
                const shopSid = openBrowser('Shop')
                setStatus('Shop', { status: 'working', agent: agentName })
                push()
                await wait(step)
                emit('bw://chat', { runId, event: { type: 'tool_result', id: 'live-open', ok: true, output: JSON.stringify({ sessionId: shopSid, profile: 'Shop' }) } })
                emit('bw://chat', { runId, event: { type: 'tool', id: 'live-nav', name: 'mcp__burrowser__navigate', input: { sessionId: shopSid, url: 'https://fernway.example/checkout' } } })
                if (shopSid) pageTo(shopSid, 'https://fernway.example/checkout', 'Checkout - Fernway Outfitters')
              }
            }
            return // stay mid-run
          }
          emit('bw://chat', { runId, event })
          results(event)
          if (event.type === 'tool' && /request_human$/.test(event.name) && scenario === 'chat') {
            handoff = {
              sessionId: sid ?? 's-work',
              identity,
              agent: 'Claude Code',
              kind: 'manual',
              host: 'linkedin.com',
              note: String(event.input.reason ?? ''),
              title: 'Sign in to LinkedIn so I can read your messages',
              text: "Claude Code is waiting on you in the window. Hand it back when you're done.",
              notifyTitle: 'Claude Code needs you on linkedin.com',
              notifyBody: 'Sign in to LinkedIn so I can read your messages.',
              primary: 'Open the window',
              opened: false,
            }
            queued = 1
            browsers = browsers.map((b) => (b.sessionId === sid ? { ...b, status: 'needs' } : b))
            setStatus(identity, { status: 'needs' })
            push()
            await new Promise<void>((r) => (releaseHuman = r))
            setStatus(identity, { status: 'working' })
            push()
          }
          await wait(event.type === 'text' ? step * 1.6 : step)
        }
        // the browser stays open, tucked away, once the run is over
        browsers = browsers.map((b) => (b.sessionId === sid ? { ...b, agent: null, status: b.shown ? 'open' : 'tucked' } : b))
        setStatus(identity, { status: 'idle', agent: null })
        push()
      })()
      void prompt
      return { runId, live: false }
    },
    chatStop: async (runId) => {
      const q = [...asks.values()].find((a) => a.runId === runId)
      q?.settle('stopped')
      return true
    },
    approvalAnswer: async (requestId, allow) => {
      const q = asks.get(requestId)
      if (!q) return false
      q.settle(allow ? 'allowed' : 'declined')
      return true
    },
    tasksList: async () => {
      await wait(scenario === 'tasks' ? 30 : 150)
      return sortTasks(taskList)
    },
    tasksCreate: async (input) => {
      const problem = taskProblem(input)
      if (problem) return fail('invalid_params', problem)
      const id = `t-${Date.now()}`
      const v = taskFromInput(id, input, Date.now(), null)
      taskList = [...taskList, v]
      taskRuns[id] = []
      emit('bw://tasks', { taskId: id })
      return v
    },
    tasksUpdate: async (id, input) => {
      const old = taskList.find((t) => t.id === id)
      if (!old) return fail('not_found', 'That task no longer exists.')
      const problem = taskProblem(input)
      if (problem) return fail('invalid_params', problem)
      const v = { ...taskFromInput(id, input, old.createdAt, old.lastDue), status: old.status, lastRun: old.lastRun, runId: old.runId }
      taskList = taskList.map((t) => (t.id === id ? v : t))
      emit('bw://tasks', { taskId: id })
      return v
    },
    tasksDelete: async (id) => {
      taskList = taskList.filter((t) => t.id !== id)
      delete taskRuns[id]
      emit('bw://tasks', { taskId: id })
    },
    tasksRunNow: async (id) => {
      const t = taskList.find((x) => x.id === id)
      if (!t) return fail('not_found', 'That task no longer exists.')
      const rec: RunRecord = {
        id: `r-${Date.now()}`,
        taskId: id,
        trigger: 'manual',
        startedAt: Date.now(),
        endedAt: null,
        outcome: { status: 'running' },
        summary: null,
        agentSession: null,
        costUsd: null,
      }
      taskRuns[id] = [rec, ...(taskRuns[id] ?? [])]
      setTask(id, { status: 'running', lastRun: rec, runId: `run-${rec.id}` })
      setTimeout(() => {
        const done: RunRecord = { ...rec, endedAt: Date.now(), outcome: { status: 'done' }, summary: 'Finished. Nothing needed your attention.' }
        taskRuns[id] = (taskRuns[id] ?? []).map((r) => (r.id === rec.id ? done : r))
        setTask(id, { status: 'done', lastRun: done, runId: null })
      }, fast ? 300 : 3000)
      return rec.id
    },
    tasksContinue: async (id) => {
      const rec = taskRuns[id]?.[0]
      if (!rec) return fail('not_found', 'That run no longer exists.')
      setTask(id, { status: 'running', runId: `run-${rec.id}-c` })
      setTimeout(() => {
        const done: RunRecord = { ...rec, endedAt: Date.now(), outcome: { status: 'done' }, summary: 'Signed in and finished.' }
        taskRuns[id] = [done, ...(taskRuns[id] ?? []).slice(1)]
        setTask(id, { status: 'done', lastRun: done, runId: null })
      }, fast ? 300 : 3000)
      return `r-${Date.now()}`
    },
    tasksDecline: async (taskId, recordId) => {
      const rec = taskRuns[taskId]?.find((r) => r.id === recordId)
      if (!rec) return fail('not_found', 'That run no longer exists.')
      const o = rec.outcome
      if (o.status !== 'needs_you' || o.kind !== 'permission' || !o.permission) {
        return fail('invalid_params', 'Only a run that waits for your OK can be declined.')
      }
      const declined: RunRecord = { ...rec, outcome: { status: 'failed', reason: `You declined: ${o.note ?? 'the request'}` } }
      taskRuns[taskId] = (taskRuns[taskId] ?? []).map((r) => (r.id === recordId ? declined : r))
      const t = taskList.find((x) => x.id === taskId)
      if (t?.lastRun?.id === recordId) setTask(taskId, { status: 'failed', lastRun: declined })
      else emit('bw://tasks', { taskId })
    },
    tasksStop: async (id) => {
      const t = taskList.find((x) => x.id === id)
      if (!t || (t.status !== 'running' && t.status !== 'waiting')) return false
      setTask(id, { status: 'stopped', runId: null })
      return true
    },
    tasksRuns: async (id) => taskRuns[id] ?? [],
    projectsList: async () => projectList,
    projectsAdd: async (path) => {
      pathTaken(path)
      const p: ProjectView = { id: `p-${Date.now()}-${projectList.length}`, name: path.split('/').filter(Boolean).pop() || 'Project', path, createdAt: Date.now(), isDefault: false, missing: false }
      projectList = [...projectList, p]
      projectsChanged()
      return p
    },
    projectsCreate: async (name) => {
      const clean = name.trim()
      if (!clean) throw { code: 'invalid_params', message: 'Give the project a name.' }
      const path = `/Users/demo/Burrowser/${clean}`
      pathTaken(path)
      const p: ProjectView = { id: `p-${Date.now()}-${projectList.length}`, name: clean, path, createdAt: Date.now(), isDefault: false, missing: false }
      projectList = [...projectList, p]
      projectsChanged()
      return p
    },
    projectsRename: async (id, name) => {
      const clean = name.trim()
      if (!clean) throw { code: 'invalid_params', message: 'Give the project a name.' }
      return patchProject(id, { name: clean })
    },
    projectsRelocate: async (id, path) => {
      projectById(id)
      pathTaken(path, id)
      return patchProject(id, { path, missing: false })
    },
    projectsRemove: async (id) => {
      if (projectById(id).isDefault) throw { code: 'invalid_params', message: 'The default project cannot be removed.' }
      // like the shell: its tasks keep running, in the default project
      const def = projectList.find((p) => p.isDefault)!
      const moved = taskList.filter((t) => t.projectId === id)
      taskList = taskList.map((t) => (t.projectId === id ? { ...t, projectId: def.id } : t))
      projectList = projectList.filter((p) => p.id !== id)
      projectsChanged()
      for (const t of moved) emit('bw://tasks', { taskId: t.id })
    },
    projectsReveal: async (id) => {
      projectById(id)
    },
    projectsRevealPath: async (path) => {
      // like the shell: only files inside a project
      if (!projectList.some((p) => path === p.path || path.startsWith(`${p.path}/`)) || path.split('/').includes('..')) {
        return fail('outside_projects', 'Burrowser only shows files inside your projects.')
      }
    },
    pickFolder: async () => '/Users/demo/game2',
    pickProfileFiles: async () => ['/mock/Shop.fpprofile'],
    handoffOpen: async () => {
      if (handoff) handoff = { ...handoff, opened: true }
      push()
    },
    handoffDone: async () => {
      browsers = browsers.map((b) => (b.status === 'needs' ? { ...b, status: 'working' } : b))
      const ended = handoff
      handoff = null
      queued = 0
      push()
      if (ended)
        emit('bw://handed-back', {
          tone: 'success',
          title: `Handed back to ${ended.agent}`,
          body: ended.opened ? 'Done. The window is tucked away.' : 'Done.',
        })
      releaseHuman?.()
      releaseHuman = null
    },
    toastLater: async () => {},
    showMainWindow: async () => {},
    mcpConfig: async () => maskSecret(MCP_CONFIG, TOKEN),
    openExternal: async (url) => {
      window.open(url, '_blank', 'noopener')
    },
    browsers: async () => {
      await wait(scenario === 'browsers' ? 60 : 150)
      if (scenario === 'browsers-error') return fail('kernel_not_found', 'Burrowser could not find its browser engine. Reinstall Burrowser, then try again.')
      return browsers
    },
    browserOpen: async (identityId) => {
      // like the shell: the wait message comes in the chosen language (looked up only when there is one)
      if (openWait(download)) return fail('engine_downloading', openWait(download, await mockT(language.lang)) ?? '')
      if (account.state === 'out') {
        // like the shell: the sheet comes up and the open waits for the person
        signInPrompt = signInPrompt ?? 'person'
        personWaits = true
        push()
        const ok = await new Promise<boolean>((r) => signInWaiters.push(r))
        if (!ok) return fail('sign_in_cancelled', 'Sign in to Burrowser to open a browser.')
      }
      await wait(400)
      const i = ids.find((x) => x.id === identityId)
      if (!i) return fail('unknown_identity', 'That profile no longer exists.')
      // like the engine: a proxy that cannot be reached (stand-in: down.*) opens nothing
      const px = proxies.get(identityId)
      if (px && /^down\./i.test(px.host) && !browsers.some((b) => b.identityId === identityId))
        return fail(
          'proxy_unreachable',
          `Couldn't reach the proxy for ${i.name} at ${px.host}:${px.port}, so its browser wasn't opened. Check that the proxy is running, or change it in the profile's proxy settings.`,
        )
      const max = SIGNED_IN.state === 'in' ? SIGNED_IN.account.plan.maxConcurrentBrowsers : 1
      if (!browsers.some((b) => b.identityId === identityId) && browsers.length >= max)
        return fail('concurrency_limit', `Your plan runs ${max} browsers at a time. Close one, then open ${i.name}.`)
      browsers = browsers.some((b) => b.identityId === identityId)
        ? browsers.map((b) => (b.identityId === identityId ? { ...b, shown: true, status: b.status === 'needs' ? 'needs' : 'open' } : b))
        : [
            ...browsers,
            {
              sessionId: `s-${identityId}`, identityId, identityName: i.name, tone: i.tone, status: 'open', shown: true,
              url: startUrls.get(identityId) ?? 'about:blank',
              host: startUrls.has(identityId) ? new URL(startUrls.get(identityId)!).hostname : null,
              title: startUrls.has(identityId) ? (TITLES[new URL(startUrls.get(identityId)!).hostname] ?? new URL(startUrls.get(identityId)!).hostname) : null,
              openedBy: { kind: 'person' }, startedAt: Date.now(),
            },
          ]
      push()
      return browsers
    },
    browserShow: async (sid) => {
      if (handoff && handoff.sessionId === sid) {
        handoff = { ...handoff, opened: true }
        push()
        return browsers
      }
      if (handoff && handoff.sessionId !== sid) return fail('window_busy', `${handoff.identity} needs you first. Finish there and hand it back, then open this window.`)
      browsers = browsers.map((b) => (b.sessionId === sid ? { ...b, shown: true, status: b.status === 'needs' ? 'needs' : 'open' } : b))
      push()
      return browsers
    },
    browserTuck: async (sid) => {
      browsers = browsers.map((b) =>
        b.sessionId === sid ? { ...b, shown: false, status: b.status === 'needs' ? 'needs' : b.openedBy.kind === 'agent' || b.agent ? 'working' : 'tucked' } : b,
      )
      push()
      return browsers
    },
    browserClose: async (sid) => {
      await wait(250)
      browsers = browsers.filter((b) => b.sessionId !== sid)
      push()
      return browsers
    },
    browserThumbnail: async (sid) => {
      await wait(scenario === 'browsers' ? 30 : 400)
      const b = browsers.find((x) => x.sessionId === sid)
      const t = b ? thumbFor(b) : undefined
      if (!t) return fail('blank_page', 'The browser shows a blank page.')
      return t
    },
    liveViewStart: async (sid, maxWidth, onMessage) => {
      if (!browsers.some((b) => b.sessionId === sid)) return fail('unknown_session', 'That browser is no longer open.')
      const id = `lv-${++liveSeq}`
      let t = 0
      const paused = scenario === 'chat-live-paused'
      const step = async () => {
        const b = browsers.find((x) => x.sessionId === sid)
        if (!b) {
          stopLive(id)
          onMessage({ type: 'ended' })
          return
        }
        const src = thumbFor(b)
        if (!src) return
        if (paused) {
          // the hidden window stopped drawing: every capture is its last paint
          if (!lastPaint.has(sid)) lastPaint.set(sid, await sampleFrame(src, 0, Math.min(maxWidth, 720)))
          if (liveViews.has(id)) onMessage({ type: 'frame', src: lastPaint.get(sid)!, source: 'capture' })
          return
        }
        const frame = await sampleFrame(src, t++, Math.min(maxWidth, 720))
        if (liveViews.has(id)) onMessage({ type: 'frame', src: frame, source: 'screencast' })
      }
      liveViews.set(id, setInterval(() => void step(), paused ? 2000 : 333))
      void step()
      return id
    },
    liveViewStop: async (id) => stopLive(id),
    liveViewStopAll: async () => {
      for (const id of [...liveViews.keys()]) stopLive(id)
    },
    identityDetail: async (id) => {
      await wait(scenario.startsWith('identity') ? 40 : 200)
      if (scenario === 'identity-error') return fail('io', 'Burrowser could not read this profile (~/.burrowser/profiles/work). Check that the disk is connected, then try again.')
      return detail(id)
    },
    identitySetProxy: async (id, proxy) => {
      await wait(300)
      if (proxy && /\.invalid$/i.test(proxy.host)) return fail('invalid_proxy', `Burrowser can't use ${proxy.host} as a proxy host. Check the address and try again.`)
      if (proxy?.password && !proxy.username) return fail('invalid_input', 'enter the proxy user name that goes with the password')
      if (!proxy) {
        proxies.delete(id)
        proxyPasswords.delete(id)
      } else {
        // password: undefined keeps the saved one, '' removes it; no user name, no password
        if (!proxy.username || proxy.password === '' || proxy.password === null) proxyPasswords.delete(id)
        else if (proxy.password) proxyPasswords.set(id, proxy.password)
        const username = proxy.username || null
        proxies.set(id, { scheme: proxy.scheme, host: proxy.host, port: proxy.port, username, hasPassword: !!username && proxyPasswords.has(id) })
      }
      return detail(id)
    },
    identityTestProxy: async (id, proxy) => {
      await wait(700)
      // same answers as the shell's stand-in: *.invalid unreachable, slow.* times out,
      // password "wrong" (or no user name on auth.*) refused
      const password = proxy.password === undefined ? proxyPasswords.get(id) : proxy.password
      const failed = (reason: ProxyFailure, message: string): ProxyTestResult => ({ status: 'failed', reason, message })
      if (/\.invalid$/i.test(proxy.host))
        return failed('cannot_connect', `Burrowser couldn't connect through the proxy at ${proxy.host}:${proxy.port}. Check the host and port, and that the proxy is running.`)
      if (/^slow\./i.test(proxy.host)) return failed('timeout', "The proxy didn't answer in time. Check that it is running, then test again.")
      if (password === 'wrong') return failed('auth_failed', "The proxy didn't accept the user name or password. Check them, then test again.")
      if (!proxy.username && /^auth\./i.test(proxy.host)) return failed('auth_failed', 'The proxy asks for a user name and password. Enter them, then test again.')
      return { status: 'ok', exit: MOCK_EXIT, latencyMs: 182 }
    },
    identitySetGroups: async (id, groups) => {
      await wait(200)
      const clean: string[] = []
      for (const g of groups.map((x) => x.trim()).filter(Boolean)) {
        if (g.length > 40) return fail('invalid_input', 'group names are 1-40 characters without line breaks')
        if (!clean.some((c) => c.toLowerCase() === g.toLowerCase())) clean.push(g)
      }
      ids = ids.map((i) => (i.id === id ? { ...i, groups: clean } : i))
      push()
      return detail(id)
    },
    identitySetStartUrl: async (id, url) => {
      await wait(200)
      const u = url?.trim()
      if (u && !/^https?:\/\/[^/\s]+/.test(u)) return fail('invalid_url', 'Use a web address that starts with https:// or http://.')
      if (u) startUrls.set(id, u)
      else startUrls.delete(id)
      return detail(id)
    },
    deviceChoices: async () => ['host', 'windows', 'mac', 'android'],
    identityNewFingerprint: async (id) => {
      await wait(400)
      if (browsers.some((b) => b.identityId === id)) return fail('identity_in_use', 'Close this profile\'s browser first, then get a new fingerprint.')
      return detail(id)
    },
    identityClearData: async (id) => {
      await wait(500)
      if (browsers.some((b) => b.identityId === id)) return fail('identity_in_use', 'Close this browser before clearing its data.')
      cleared.add(id)
      return detail(id)
    },
    kernelStatus: async () => kernel,
    kernelCatalog: async () => {
      await wait(scenario.startsWith('settings') ? 30 : 200)
      return catalogView()
    },
    kernelInstall: async (version) => {
      const r = offered.find((x) => x.id === version)
      if (!r) return fail('not_found', 'This version is no longer offered for this computer.')
      if (installedK.some((k) => k.id === version)) return api.kernelUse(version)
      await runDownload(r, installedK.length === 0, (k) => {
        installedK = installedK.map((x) => ({ ...x, pinned: x.id === k.id, pending: x.id === k.id && !x.active }))
      })
      return catalogView()
    },
    kernelRemove: async (version) => {
      await wait(300)
      const k = catalogView().installed.find((x) => x.id === version)
      if (!k) return fail('not_found', 'This version is no longer on this computer.')
      if (k.active) return fail('kernel_active', 'Burrowser uses this version now. Choose another version first, then remove this one.')
      if (k.inUse) return fail('kernel_in_use', 'A browser is still running on this version. Close it, then try again.')
      installedK = installedK.filter((x) => x.id !== version)
      return catalogView()
    },
    kernelUse: async (version) => {
      await wait(200)
      if (version && !installedK.some((k) => k.id === version)) return fail('not_found', 'This version is no longer on this computer.')
      installedK = installedK.map((x) => ({ ...x, pinned: x.id === version, pending: x.id === version && !x.active }))
      return catalogView()
    },
    kernelCheckUpdates: async () => {
      if (installedK.length === 0) {
        // "Try again" after a failed first download
        await runDownload(offered[1], true, activate)
        return catalogView()
      }
      await wait(fast ? 50 : 700)
      // like the shell: with automatic updates on and nothing pinned, the newest version downloads
      const newest = offered[0]
      if (autoUpdate && !installedK.some((k) => k.pinned) && !installedK.some((k) => k.id === newest.id)) {
        await runDownload(newest, false, (k) => (installedK = installedK.map((x) => (x.id === k.id ? { ...x, pending: true } : x))))
      }
      lastCheckedAt = Date.now()
      return catalogView()
    },
    kernelSetAutoUpdate: async (enabled) => {
      autoUpdate = enabled
      return enabled
    },
    appUpdateState: async () => appUpdate,
    appUpdateCheck: async () => {
      if (appUpdate.status.state === 'off') return appUpdate
      if (updateRun) {
        await updateRun
        return appUpdate
      }
      const before = appUpdate.status
      setUpdate({ status: { state: 'checking' } })
      await wait(fast ? 20 : 900)
      setUpdate({ status: before, lastCheckedAt: Date.now() })
      if (before.state === 'available' && appUpdate.installKind === 'self' && appUpdate.autoDownload) {
        updateRun = runUpdateDownload()
        await updateRun
      }
      return appUpdate
    },
    appUpdateDownload: async () => {
      if (appUpdate.installKind !== 'self') return appUpdate
      if (appUpdate.status.state !== 'available' && appUpdate.status.state !== 'failed') return appUpdate
      updateRun = runUpdateDownload()
      await updateRun
      return appUpdate
    },
    appUpdateRestart: async (confirmed) => {
      if (appUpdate.status.state !== 'ready') return fail('not_ready', 'No update is downloaded yet. Use Check for updates first.')
      if (!confirmed && browsers.length > 0) {
        const n = browsers.length
        return fail('confirm_restart', `Restarting now will close ${n === 1 ? '1 open browser' : `${n} open browsers`}. Your profiles and their sign-ins stay as they are.`)
      }
      // what the person sees after the restart
      await wait(fast ? 20 : 900)
      browsers = []
      push()
      setUpdate({ currentVersion: NEXT, status: { state: 'upToDate' }, required: null, lastCheckedAt: Date.now() })
    },
    appUpdateSetAuto: async (enabled) => {
      setUpdate({ autoDownload: enabled })
      if (enabled && appUpdate.installKind === 'self' && appUpdate.status.state === 'available') updateRun = runUpdateDownload()
      return appUpdate
    },
    i18nGet: async () => language,
    i18nSet: async (setting) => {
      language = isLang(setting) ? { setting, lang: setting } : { setting: 'system', lang: 'en' }
      emit('bw://language', language)
      return language
    },
    autostartGet: async () => false,
    autostartSet: async (enabled) => enabled,
    on: (event, cb) => {
      const set = listeners.get(event) ?? new Set()
      set.add(cb as (p: unknown) => void)
      listeners.set(event, set)
      return () => set.delete(cb as (p: unknown) => void)
    },
  }
  return api
}

/** Full plans as the shell keeps them; the UI only ever gets the masked copy. */
function fullPlan(id: AgentId): ConnectPlan {
    const planId = `plan-${id}`
      const ep = 'http://127.0.0.1:47800/mcp'
      if (id === 'claude')
        return {
          id: planId,
          agentId: id,
          secret: TOKEN,
          steps: [
            {
              kind: 'command',
              argv: [],
              display: `claude mcp add --scope user --transport http burrowser ${ep} --header 'Authorization: Bearer ${TOKEN}'`,
            },
          ],
        }
      if (id === 'hermes') {
        const before = 'model: hermes-4-70b\nmcp_servers:\n  github:\n    command: gh-mcp\n'
        return {
          id: planId,
          agentId: id,
          secret: TOKEN,
          steps: [
            {
              kind: 'file',
              path: '/Users/you/.hermes/config.yaml',
              before,
              after: `model: hermes-4-70b\nmcp_servers:\n  burrowser:\n    url: "${ep}"\n    headers:\n      Authorization: "Bearer ${TOKEN}"\n  github:\n    command: gh-mcp\n`,
            },
          ],
        }
      }
      const before = '# Codex settings\nmodel = "gpt-5.1-codex"\n'
      return {
        id: planId,
        agentId: id,
        secret: TOKEN,
        steps: [
          {
            kind: 'file',
            path: '/Users/you/.codex/config.toml',
            before,
            after: `${before}\n[mcp_servers.burrowser]\nurl = "${ep}"\nhttp_headers = { Authorization = "Bearer ${TOKEN}" }\n`,
          },
        ],
      }
    
}

function maskPlan(p: ConnectPlan): ConnectPlan {
  const m = (t: string) => maskSecret(t, p.secret)
  return {
    ...p,
    secret: '',
    steps: p.steps.map((s) => (s.kind === 'file' ? { ...s, before: m(s.before), after: m(s.after) } : { ...s, argv: [], display: m(s.display) })),
  }
}

const MCP_CONFIG = `{"mcpServers":{"burrowser":{"type":"http","url":"http://127.0.0.1:47800/mcp","headers":{"Authorization":"Bearer ${TOKEN}"}}}}`

import { tEn, type T } from '../i18n/core'
import type { BrowserStatus, BrowserView, IdentityView, PersonaSummary, ProxyInput, ProxyScheme, ProxyTestResult, ProxyView } from '../bridge/types'

const AGENT_NAMES: Record<string, string> = {
  'claude-code': 'Claude Code',
  'claude-ai': 'Claude',
  claude: 'Claude Code',
  codex: 'Codex',
  'codex-mcp-client': 'Codex',
  'gemini-cli': 'Gemini CLI',
  gemini: 'Gemini CLI',
  cursor: 'Cursor',
  'cursor-vscode': 'Cursor',
  openclaw: 'OpenClaw',
  hermes: 'Hermes',
  opencode: 'OpenCode',
  'gemini-cli-mcp-client': 'Gemini CLI',
  copilot: 'GitHub Copilot',
  'copilot-cli': 'GitHub Copilot',
  grok: 'Grok Build',
  'grok-shell-burrowser': 'Grok Build',
  qwen: 'Qwen Code',
  'qwen-cli-mcp-client-burrowser': 'Qwen Code',
  windsurf: 'Windsurf',
  cline: 'Cline',
  kiro: 'Kiro',
}

/** MCP client names ("claude-code") as people know them ("Claude Code"). */
export function agentDisplayName(raw?: string | null): string | null {
  const n = raw?.trim()
  if (!n) return null
  return AGENT_NAMES[n.toLowerCase()] ?? n
}

/** The name of the agent using a browser, or null when the person or an unnamed agent is. */
export function usingAgentName(b: Pick<BrowserView, 'agent' | 'openedBy'>): string | null {
  if (b.agent) return agentDisplayName(b.agent) ?? b.agent
  if (b.openedBy.kind === 'person') return null
  return agentDisplayName(b.openedBy.name)
}

/**
 * A browser card's line about who has it: "Claude Code is waiting on you", "An agent is using it".
 * Whole sentences per case, so no fallback word is put into another sentence.
 * `openedByYou` is the line for a browser the person opened and no agent is on.
 */
export function usingLine(b: Pick<BrowserView, 'agent' | 'openedBy' | 'status'>, openedByYou: () => string, t: T = tEn): string {
  const who = usingAgentName(b)
  const person = usedByPerson(b)
  if (b.status === 'needs') {
    if (who) return t('browsers.meta.waiting', { who })
    return person ? t('browsers.meta.waitingYou') : t('browsers.meta.waitingAgent')
  }
  if (person) return openedByYou()
  return who ? t('browsers.meta.using', { who }) : t('browsers.meta.usingAgent')
}

/** True when the person opened the browser themselves and no agent is on it. */
export function usedByPerson(b: Pick<BrowserView, 'agent' | 'openedBy'>): boolean {
  return !b.agent && b.openedBy.kind === 'person'
}

/** The agent to name in "Close X while ... is using it?", or null when none is known. */
export function closingAgent(b: Pick<BrowserView, 'agent' | 'openedBy'>): string | null {
  if (b.agent) return agentDisplayName(b.agent) ?? b.agent
  return b.openedBy.kind === 'agent' ? agentDisplayName(b.openedBy.name) : null
}

/** What a thumbnail shows; a new key means the picture is out of date. */
export function thumbKey(b: Pick<BrowserView, 'url' | 'title'>): string {
  return `${b.url ?? ''}|${b.title ?? ''}`
}

/** Browsers that are new or changed page since their last picture. */
export function changedSessions(seen: Record<string, string>, browsers: BrowserView[]): BrowserView[] {
  return browsers.filter((b) => seen[b.sessionId] !== thumbKey(b))
}

/** True when an agent may be in the middle of something in this browser. */
export function agentIsUsing(b: Pick<BrowserView, 'agent' | 'openedBy' | 'status'>): boolean {
  return !!b.agent || b.openedBy.kind === 'agent' || b.status === 'needs'
}

/** The status pill of a browser: its class and its text in the UI language. */
export function browserPill(status: BrowserStatus, t: T = tEn): { cls: string; text: string } {
  switch (status) {
    case 'needs':
      return { cls: 'bw-pill bw-pill--needs', text: t('common.status.needs') }
    case 'working':
      return { cls: 'bw-pill bw-pill--working', text: t('common.status.working') }
    case 'open':
      return { cls: 'bw-pill bw-pill--open', text: t('browsers.pill.open') }
    default:
      return { cls: 'bw-pill bw-pill--idle', text: t('common.status.tucked') }
  }
}

/** The page line on a card: title, else host, else a plain description. */
export function pageLine(b: Pick<BrowserView, 'title' | 'host' | 'url'>, t: T = tEn): { title: string; host: string | null } {
  const blank = !b.url || b.url === 'about:blank' || b.url.startsWith('chrome://newtab')
  if (blank) return { title: t('browsers.blankPage'), host: null }
  return { title: b.title?.trim() || b.host || t('browsers.loadingPage'), host: b.host ?? null }
}

/** Identities with no running browser, most recently used first. */
export function notRunning(identities: IdentityView[], browsers: BrowserView[]): IdentityView[] {
  const running = new Set(browsers.map((b) => b.identityId))
  return identities
    .filter((i) => !running.has(i.id) && !i.running)
    .sort((a, b) => (b.lastUsedAt ?? b.createdAt) - (a.lastUsedAt ?? a.createdAt))
}

export function formatBytes(n: number, t: T = tEn): string {
  if (n < 1000) return t('browsers.bytes', { n })
  const units = ['KB', 'MB', 'GB', 'TB']
  let v = n
  let u = -1
  while (v >= 1000 && u < units.length - 1) {
    v /= 1000
    u++
  }
  return `${v >= 100 ? Math.round(v) : v.toFixed(1).replace(/\.0$/, '')} ${units[u]}`
}

export type ProxyMode = 'none' | ProxyScheme

export interface ProxyForm {
  mode: ProxyMode
  host: string
  port: string
  username: string
  /** Empty with a saved password means "keep it". */
  password: string
  /** Remove the saved password on save. */
  clearPassword: boolean
}

export type ProxyField = 'host' | 'port' | 'username' | 'password'

export function proxyForm(p?: ProxyView | null): ProxyForm {
  if (!p) return { mode: 'none', host: '', port: '', username: '', password: '', clearPassword: false }
  return { mode: p.scheme, host: p.host, port: String(p.port), username: p.username ?? '', password: '', clearPassword: false }
}

export const DEFAULT_PORT: Record<ProxyScheme, string> = { http: '8080', https: '443', socks5: '1080' }

/** Checks the form; returns the input to save or the problem per field. */
export function proxyInput(
  f: ProxyForm,
  t: T = tEn,
): { ok: true; input: ProxyInput | null } | { ok: false; errors: Partial<Record<ProxyField, string>> } {
  if (f.mode === 'none') return { ok: true, input: null }
  const errors: Partial<Record<ProxyField, string>> = {}
  let host = f.host.trim()
  // people paste "socks5://host:1080"; take the host and port out of it
  const m = /^[a-z0-9]+:\/\/([^/:]+)(?::(\d+))?\/?$/i.exec(host)
  let port = f.port.trim()
  if (m) {
    host = m[1]
    if (!port && m[2]) port = m[2]
  }
  if (!host) errors.host = t('proxy.error.host')
  else if (/[\s/@]/.test(host)) errors.host = t('proxy.error.hostOnly')
  const n = Number(port)
  if (!port) errors.port = t('proxy.error.port')
  else if (!/^\d+$/.test(port) || n < 1 || n > 65535) errors.port = t('proxy.error.portRange')
  // The engine takes the credentials inline in its proxy switch: printable ASCII without spaces
  // or ; , = (and no : in the user name), at most 255 characters each.
  const username = f.username.trim()
  const fits = (s: string) => s.length <= 255 && /^[\x21-\x7e]*$/.test(s) && !/[;,=]/.test(s)
  if (username && (!fits(username) || username.includes(':')))
    errors.username = t('proxy.error.username')
  if (f.password && !username) errors.username = t('proxy.error.usernameNeeded')
  if (f.password && !fits(f.password)) errors.password = t('proxy.error.password')
  if (Object.keys(errors).length) return { ok: false, errors }
  if (!username) return { ok: true, input: { scheme: f.mode, host, port: n, username: null, password: null } }
  // undefined keeps the saved password, '' removes it
  const password = f.password ? f.password : f.clearPassword ? '' : undefined
  return { ok: true, input: { scheme: f.mode, host, port: n, username, password } }
}

/**
 * What the password field stands for: the saved one ('saved'), one the person typed, one to be
 * removed on save, none, or a saved one the keychain would not give back ('unreadable').
 */
export function passwordState(p: Pick<ProxyView, 'hasPassword' | 'passwordUnreadable'> | null | undefined, f: ProxyForm): 'saved' | 'typed' | 'removed' | 'none' | 'unreadable' {
  if (!f.username.trim()) return 'none'
  if (f.password) return 'typed'
  if (f.clearPassword) return 'removed'
  if (p?.passwordUnreadable) return 'unreadable'
  return p?.hasPassword ? 'saved' : 'none'
}

/** The proxy a test ran with, for the failure line (host and port as sent, the user name if any). */
export type TestedProxy = Pick<ProxyInput, 'host' | 'port' | 'username'>

/**
 * One line for a proxy test: the exit IP, where it is, the round trip; or why it failed, worded
 * from the failure code like the engine words it. Without `proxy`, or for a lookup failure whose
 * detail cannot be found in the engine's text, the engine's own message is shown.
 */
export function proxyTestLine(r: ProxyTestResult, t: T = tEn, proxy?: TestedProxy): string {
  if (r.status === 'failed') {
    if (!proxy) return r.message
    switch (r.reason) {
      case 'cannot_connect':
        return t('proxy.test.failed.cannotConnect', { host: proxy.host, port: proxy.port })
      case 'auth_failed':
        return t(proxy.username ? 'proxy.test.failed.authRejected' : 'proxy.test.failed.authNeeded')
      case 'timeout':
        return t('proxy.test.failed.timeout')
      case 'lookup_failed': {
        const detail = /\((.*)\)\. Try again in a moment\.$/.exec(r.message)?.[1]
        return detail === undefined ? r.message : t('proxy.test.failed.lookupFailed', { detail })
      }
      default:
        return r.message
    }
  }
  const e = r.exit
  const place = [e.city, e.country || e.countryCode].filter(Boolean).join(', ') || t('proxy.test.unknownPlace')
  return t('proxy.test.line', { ip: e.ip, place, ms: r.latencyMs })
}

/** Where a profile's time zone and language come from, for its fingerprint section. */
export function geoSourceLine(p: Pick<PersonaSummary, 'geoSource' | 'geoPlace'>, t: T = tEn): string {
  switch (p.geoSource) {
    case 'proxy':
      return p.geoPlace ? t('profile.geo.proxyPlace', { place: p.geoPlace }) : t('profile.geo.proxy')
    case 'network':
      return p.geoPlace ? t('profile.geo.networkPlace', { place: p.geoPlace }) : t('profile.geo.computer')
    default:
      return t('profile.geo.computer')
  }
}

/** The device names the engine sends (in English), and their keys. */
const DEVICE_KEYS: Record<string, string> = {
  'Same as this computer': 'newProfile.device.host',
  'Windows PC': 'newProfile.device.windows',
  Mac: 'newProfile.device.mac',
  'Android phone': 'newProfile.device.android',
}

/**
 * A persona's device in the person's language: "Android phone (SM-S918U)" keeps its model.
 * Compare against the raw English value; translate only for display. Unknown names show as is.
 */
export function deviceName(raw: string, t: T = tEn): string {
  const m = raw.match(/^(.*?)( \(.*\))?$/)
  const base = m?.[1] ?? raw
  const key = DEVICE_KEYS[base]
  return key ? t(key) + (m?.[2] ?? '') : raw
}

/** The device notes the engine sends (in English), and their keys. */
const DEVICE_NOTE_KEYS: Record<string, string> = {
  'This profile looks like an Android phone. Fonts and some graphics details still come from this computer.': 'profile.fp.deviceNote.android',
  'This profile looks like a Windows PC. Fonts and some graphics details still come from this computer.': 'profile.fp.deviceNote.windows',
  'This profile looks like a Mac. Its screen, hardware, fonts and graphics still come from this computer.': 'profile.fp.deviceNote.mac',
  'This profile looks like a Linux computer. Its screen, hardware, fonts and graphics still come from this computer.': 'profile.fp.deviceNote.linux',
}

/** What still comes from this computer, in the person's language. Unknown text shows as is. */
export function deviceNote(raw: string, t: T = tEn): string {
  const key = DEVICE_NOTE_KEYS[raw]
  return key ? t(key) : raw
}

/** The opening sentences of a profile's Fingerprint section, for the device it presents. */
export function fingerprintIntro(p: Pick<PersonaSummary, 'device' | 'gpu'>, name: string, t: T = tEn): string {
  if (p.device === 'Same as this computer') return t('profile.intro.host', { name })
  const english = p.device.replace(/ \(.*\)$/, '')
  // the article is an English matter; other languages carry the same text in both keys
  const an = /^[AEIOU]/.test(english)
  const vars = { name, device: deviceName(english, t) }
  if (p.gpu) return t(an ? 'profile.intro.gpu.an' : 'profile.intro.gpu.a', vars)
  return t(an ? 'profile.intro.noGpu.an' : 'profile.intro.noGpu.a', vars)
}

/** The Device line: the device and where it came from. */
export function deviceLine(p: Pick<PersonaSummary, 'device' | 'deviceOrigin'>, t: T = tEn): string {
  switch (p.deviceOrigin) {
    case 'library':
      return t('profile.device.library', { device: deviceName(p.device, t) })
    case 'builtin':
      return t('profile.device.builtin', { device: deviceName(p.device, t) })
    case 'generated':
      return t('profile.device.generated', { device: deviceName(p.device, t) })
    default:
      return deviceName(p.device, t)
  }
}

/** "Chrome 158": the user agent's major, else the engine version's. */
export function browserLabel(p: Pick<PersonaSummary, 'uaMajor' | 'browserVersion'>): string {
  const major = p.uaMajor ?? (p.browserVersion ? Number(p.browserVersion.split('.')[0]) : null)
  return major ? `Chrome ${major}` : 'Chrome'
}

/** A first letter tile for a site without loading its favicon. */
export function siteInitial(site: string): string {
  const s = site.replace(/^www\./, '')
  return (s.match(/[a-z0-9]/i)?.[0] ?? '?').toUpperCase()
}

/**
 * Refreshes thumbnails every `ms` while `active()` says the screen is visible and the window
 * focused. Returns a stop function. Ticks never overlap.
 */
export function startPolling(
  tick: () => Promise<void>,
  active: () => boolean,
  ms = 3000,
  immediate = true,
  timers: Pick<typeof globalThis, 'setTimeout' | 'clearTimeout'> = globalThis,
): () => void {
  let stopped = false
  let handle: ReturnType<typeof setTimeout> | undefined
  const loop = async () => {
    if (stopped) return
    if (active()) {
      try {
        await tick()
      } catch {
        // a failed refresh keeps the last picture
      }
    }
    if (!stopped) handle = timers.setTimeout(loop, ms)
  }
  if (immediate) void loop()
  else handle = timers.setTimeout(loop, ms)
  return () => {
    stopped = true
    if (handle !== undefined) timers.clearTimeout(handle)
  }
}

/** The sidebar's profiles: the ones with a browser open, the most recently opened first. */
export function openProfiles(identities: IdentityView[], browsers: BrowserView[] | null | undefined, max = 6): { shown: IdentityView[]; more: number } {
  const opened = new Map<string, number>()
  for (const b of browsers ?? []) opened.set(b.identityId, Math.max(opened.get(b.identityId) ?? 0, b.startedAt))
  // an identity can say it is running before the browser list has it
  const open = identities.filter((i) => opened.has(i.id) || i.running || i.status === 'needs' || i.status === 'working')
  const sorted = open
    .map((i, at) => ({ i, at, t: opened.get(i.id) ?? 0 }))
    .sort((a, b) => b.t - a.t || a.at - b.at)
    .map((x) => x.i)
  return { shown: sorted.slice(0, max), more: Math.max(0, sorted.length - max) }
}

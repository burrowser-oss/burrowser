import type { BrowserView } from '../bridge/types'
import type { Item, ToolCall } from './thread'

/** Tools that act in one browser: the panel follows the browser they touch. */
const TOUCH = /(?:^|__)(open_profile|navigate|click|fill|read_page|screenshot|request_human)$/
const OPEN = /(?:^|__)open_profile$/

/** One browser action of the conversation: which browser it touched. */
export interface Touch {
  callId: string
  open: boolean
  sessionId?: string
  identity?: string
}

function parse(output?: string): Record<string, unknown> | null {
  if (!output) return null
  try {
    const v = JSON.parse(output)
    return v && typeof v === 'object' ? (v as Record<string, unknown>) : null
  } catch {
    return null
  }
}

function str(v: unknown): string | undefined {
  return typeof v === 'string' && v.trim() ? v : undefined
}

/** The browser a tool call touched, if it touched one. A failed or unfinished open touched nothing yet. */
export function touchOf(c: ToolCall): Touch | null {
  if (!TOUCH.test(c.name)) return null
  if (OPEN.test(c.name)) {
    if (c.status !== 'done') return null
    const out = parse(c.output)
    return { callId: c.id, open: true, sessionId: str(out?.sessionId), identity: str(out?.profile) ?? str(c.input.profile) }
  }
  if (c.status === 'error') return null
  const sid = str(c.input.sessionId)
  return sid ? { callId: c.id, open: false, sessionId: sid } : null
}

/** Every browser action in the conversation, oldest first. */
export function touches(items: Item[]): Touch[] {
  const out: Touch[] = []
  for (const it of items) {
    if (it.kind !== 'tools') continue
    for (const c of it.calls) {
      const t = touchOf(c)
      if (t) out.push(t)
    }
  }
  return out
}

/** True when one of the conversation's runs opened or used this browser (from the shell). */
export function ownedBy(b: Pick<BrowserView, 'runIds'>, runIds: readonly string[]): boolean {
  return !!b.runIds?.some((r) => runIds.includes(r))
}

/**
 * The running browser a touch means: by session id, else by identity name among the browsers
 * this conversation's runs used (never someone else's browser of the same identity).
 */
export function browserFor(t: Pick<Touch, 'sessionId' | 'identity'>, browsers: BrowserView[], runIds: readonly string[]): BrowserView | undefined {
  const byId = t.sessionId ? browsers.find((b) => b.sessionId === t.sessionId) : undefined
  if (byId) return byId
  const name = t.identity?.toLowerCase()
  return name ? browsers.find((b) => b.identityName.toLowerCase() === name && ownedBy(b, runIds)) : undefined
}

export interface Followed {
  /** Browsers the conversation used that are still open, most recently touched first. */
  sessions: BrowserView[]
  /** The one the agent touched last (null: none open). */
  latest: string | null
  /** The last successful open_profile call; a newer one ends a manual pick. */
  lastOpen: string | null
}

/**
 * Which open browsers this conversation's agent used: from its tool calls, else (an agent that
 * reports no tool calls, like OpenClaw) the browsers the shell says its runs opened or used.
 */
export function followed(items: Item[], browsers: BrowserView[], runIds: readonly string[]): Followed {
  const ts = touches(items)
  const order: BrowserView[] = []
  let lastOpen: string | null = null
  for (let i = ts.length - 1; i >= 0; i--) {
    const t = ts[i]
    if (t.open && lastOpen === null) lastOpen = t.callId
    const b = browserFor(t, browsers, runIds)
    if (b && !order.some((o) => o.sessionId === b.sessionId)) order.push(b)
  }
  if (order.length === 0 && ts.length === 0) {
    order.push(...browsers.filter((b) => ownedBy(b, runIds)).sort((x, y) => y.startedAt - x.startedAt))
  }
  return { sessions: order, latest: order[0]?.sessionId ?? null, lastOpen }
}

/** Tools that change what the page shows (reading it does not). */
const VISIBLE = /(?:^|__)(navigate|click|fill)$/

/** When the agent last changed something in this browser (navigate, click or fill started or ended). */
export function lastActivity(items: Item[], b: BrowserView, browsers: BrowserView[], runIds: readonly string[]): number {
  let at = 0
  for (const it of items) {
    if (it.kind !== 'tools') continue
    for (const c of it.calls) {
      if (!VISIBLE.test(c.name)) continue
      const t = touchOf(c)
      if (t && browserFor(t, browsers, runIds)?.sessionId === b.sessionId) at = Math.max(at, c.endedAt ?? c.startedAt)
    }
  }
  return at
}

/** How long a screencast frame counts as live, and how long a picture may stay unchanged after the agent acted. */
export const LIVE_FOR_MS = 3500
export const STALE_AFTER_MS = 2500

export type FrameState =
  | { kind: 'live' }
  | { kind: 'updated'; ageS: number }
  | { kind: 'stale' }
  | { kind: 'paused' }
  | { kind: 'connecting' }

/**
 * What the picture can honestly claim. "live" only while screencast frames arrive; captures
 * say how old they are; no picture, or one that did not change although the agent acted in the
 * browser since, is "stale" (the hidden window is not drawing).
 */
export function frameState(p: {
  wanted: boolean
  startedAt: number | null
  lastScreencastAt: number | null
  lastCaptureAt: number | null
  changedAt: number | null
  activityAt: number
  now: number
}): FrameState {
  if (!p.wanted) return { kind: 'paused' }
  if (p.lastScreencastAt !== null && p.now - p.lastScreencastAt < LIVE_FOR_MS) return { kind: 'live' }
  const last = Math.max(p.lastScreencastAt ?? 0, p.lastCaptureAt ?? 0)
  if (!last) return p.startedAt !== null && p.now - p.startedAt >= LIVE_FOR_MS ? { kind: 'stale' } : { kind: 'connecting' }
  const changed = p.changedAt ?? last
  // a working screencast sends nothing while the page is still, so an unchanged picture after
  // a step proves nothing; only a view that never got a screencast frame can be called stale
  if (p.lastScreencastAt === null && p.activityAt > changed && p.now - p.activityAt >= STALE_AFTER_MS) return { kind: 'stale' }
  return { kind: 'updated', ageS: Math.max(0, Math.round((p.now - last) / 1000)) }
}

/** The person's choice among the browsers, held until the agent opens an identity again. */
export interface SessionPick {
  sessionId: string
  /** `lastOpen` when the person picked. */
  afterOpen: string | null
}

/** The browser the panel shows: the person's pick while it holds, else the agent's latest. */
export function shownSession(f: Followed, pick: SessionPick | null): string | null {
  if (pick && pick.afterOpen === f.lastOpen && f.sessions.some((s) => s.sessionId === pick.sessionId)) return pick.sessionId
  return f.latest
}

/** How long frames keep coming after a run ends. */
export const IDLE_AFTER_RUN_MS = 30_000

/**
 * Whether frames should flow: only while the panel and the app window are visible, and while
 * the agent runs, the person is needed, or the run ended less than 30 s ago.
 */
export function liveWanted(p: { panelVisible: boolean; windowVisible: boolean; running: boolean; needs: boolean; endedAt: number | null; now: number }): boolean {
  if (!p.panelVisible || !p.windowVisible) return false
  if (p.running || p.needs) return true
  return p.endedAt !== null && p.now - p.endedAt < IDLE_AFTER_RUN_MS
}

/** Device pixels to ask for: the frame's CSS width times the pixel ratio, in steps of 64. */
export function frameWidth(cssWidth: number, dpr: number): number {
  const px = Math.max(160, Math.round(cssWidth * Math.max(1, Math.min(dpr || 1, 3))))
  return Math.min(1600, Math.ceil(px / 64) * 64)
}

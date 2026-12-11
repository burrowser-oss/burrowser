import { tEn, type T, type Vars } from '../i18n/core'
import type { ChatEvent } from '../bridge/types'

/** 'asking' to 'cancelled' are permission cards: waiting for the person, then how it ended. */
export type ToolStatus = 'running' | 'done' | 'error' | 'needs' | 'asking' | 'allowed' | 'declined' | 'cancelled'

export interface ToolCall {
  id: string
  /** 'permission': the agent asks the person to allow `name` with `input` (a card, not a browser action). */
  kind?: 'permission'
  /** The request id to answer with approvalAnswer (permission cards only). */
  permissionId?: string
  /** The person's answer reached the shell; the card stays locked until permission_answered settles it. */
  answerSent?: 'allow' | 'decline'
  /** Cancelled here because the shell said the request was no longer waiting; a later permission_answered still wins. */
  localOnly?: boolean
  name: string
  input: Record<string, unknown>
  status: ToolStatus
  output?: string
  startedAt: number
  endedAt?: number
}

export type Item =
  | { kind: 'user'; id: string; text: string; at: number; runId?: string }
  | { kind: 'agent'; id: string; text: string; at: number; agent: string }
  | { kind: 'tools'; id: string; calls: ToolCall[] }
  /** `text` is English; with `key` the notice is shown in the UI language (see noticeText), so it follows a language change. */
  | { kind: 'notice'; id: string; tone: 'error' | 'info'; text: string; key?: string; vars?: Vars }
  /** A file the browser downloaded for the run; `path` is absolute. */
  | { kind: 'download'; id: string; path: string; name: string; at: number }

export interface ThreadState {
  items: Item[]
  running: string | null
  agent: string
  identity: string
  /** Agent session to resume on the next prompt. */
  sessionId?: string
  lastDurationMs?: number
  /** Permission requests already answered: a request that arrives after its answer is not drawn. */
  answered?: string[]
}

export type ThreadInput =
  | { kind: 'reset' }
  /** approvalAnswer took the person's answer for request `id`. */
  | { kind: 'answer_sent'; id: string; allow: boolean }
  /** approvalAnswer said request `id` is no longer waiting. */
  | { kind: 'answer_lost'; id: string; at: number }
  | { kind: 'user'; id: string; text: string; at: number; runId: string; agent: string; identity: string }
  | { runId: string; event: ChatEvent; at: number }

/** The `done` error of a run that was open when the window closed (see conversations.restore). */
export const CLOSED_BEFORE_FINISH = 'Burrowser closed before this request finished.'

/** A notice's text in the UI language. */
export function noticeText(it: Extract<Item, { kind: 'notice' }>, t: T): string {
  return it.key ? t(it.key, it.vars) : it.text
}

export function emptyThread(): ThreadState {
  return { items: [], running: null, agent: 'Claude Code', identity: '' }
}

const HUMAN = /request_human$/

const OPEN: ToolStatus[] = ['running', 'needs', 'asking']

/** A run is over: actions still going count as done, cards still asking as cancelled. */
function settle(items: Item[], at: number): Item[] {
  return items.map((it) =>
    it.kind === 'tools' && it.calls.some((c) => OPEN.includes(c.status))
      ? {
          ...it,
          calls: it.calls.map((c) => (OPEN.includes(c.status) ? { ...c, status: c.status === 'asking' ? ('cancelled' as const) : ('done' as const), endedAt: at } : c)),
        }
      : it,
  )
}

function pushCall(items: Item[], call: ToolCall) {
  const last = items[items.length - 1]
  if (last?.kind === 'tools') items[items.length - 1] = { ...last, calls: [...last.calls, call] }
  else items.push({ kind: 'tools', id: `g-${call.id}`, calls: [call] })
}

function patchCard(items: Item[], id: string, when: (c: ToolCall) => boolean, f: (c: ToolCall) => ToolCall): Item[] {
  const hit = (c: ToolCall) => c.permissionId === id && when(c)
  return items.map((it) => (it.kind === 'tools' && it.calls.some(hit) ? { ...it, calls: it.calls.map((c) => (hit(c) ? f(c) : c)) } : it))
}

function hasPermission(items: Item[], id: string): boolean {
  return items.some((it) => it.kind === 'tools' && it.calls.some((c) => c.permissionId === id))
}

/** The last part of a path (macOS, Linux or Windows separators). */
export function fileName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] ?? path
}

/** Whether `runId` is a run this thread started (its download may finish after the run ended). */
export function hasRun(s: ThreadState, runId: string): boolean {
  return s.running === runId || s.items.some((it) => it.kind === 'user' && it.runId === runId)
}

/** The session to continue with `agent`, if the thread's last run was with that agent. */
export function resumeFor(s: ThreadState, agent: string): string | undefined {
  return s.agent === agent ? s.sessionId : undefined
}

export function reduceThread(s: ThreadState, input: ThreadInput): ThreadState {
  if ('kind' in input) {
    if (input.kind === 'reset') return emptyThread()
    if (input.kind === 'answer_sent') {
      const allow = input.allow
      return { ...s, items: patchCard(s.items, input.id, (c) => c.status === 'asking' && !c.answerSent, (c) => ({ ...c, answerSent: allow ? 'allow' : 'decline' })) }
    }
    if (input.kind === 'answer_lost') {
      const at = input.at
      // an answer already on its way is settled by its own event, not here
      return { ...s, items: patchCard(s.items, input.id, (c) => c.status === 'asking' && !c.answerSent, (c) => ({ ...c, status: 'cancelled', localOnly: true, endedAt: at })) }
    }
    return {
      ...s,
      agent: input.agent,
      identity: input.identity,
      running: input.runId,
      // a session belongs to the agent that made it
      sessionId: input.agent === s.agent ? s.sessionId : undefined,
      items: [...s.items, { kind: 'user', id: input.id, text: input.text, at: input.at, runId: input.runId }],
    }
  }
  if (input.event.type === 'download') {
    const { path } = input.event
    if (!hasRun(s, input.runId) || s.items.some((it) => it.kind === 'download' && it.path === path)) return s
    return { ...s, items: [...s.items, { kind: 'download', id: `dl-${input.runId}-${s.items.length}`, path, name: fileName(path), at: input.at }] }
  }
  if (input.runId !== s.running) return s
  const { event: e, at } = input
  const items = [...s.items]
  switch (e.type) {
    case 'init': {
      const next = { ...s, sessionId: e.sessionId ?? s.sessionId }
      if (e.mcpOk === false) {
        next.items = [
          ...items,
          {
            kind: 'notice',
            id: `mcp-${input.runId}`,
            tone: 'error',
            text: tEn('thread.mcpUnreachable', { agent: s.agent }),
            key: 'thread.mcpUnreachable',
            vars: { agent: s.agent },
          },
        ]
      }
      return next
    }
    case 'text':
      return { ...s, items: [...items, { kind: 'agent', id: e.id, text: e.text, at, agent: s.agent }] }
    case 'tool': {
      pushCall(items, { id: e.id, name: e.name, input: e.input ?? {}, status: HUMAN.test(e.name) ? 'needs' : 'running', startedAt: at })
      return { ...s, items }
    }
    case 'tool_result':
      return {
        ...s,
        items: items.map((it) =>
          it.kind === 'tools' && it.calls.some((c) => c.id === e.id)
            ? { ...it, calls: it.calls.map((c) => (c.id === e.id ? { ...c, status: e.ok ? 'done' : 'error', output: e.output, endedAt: at } : c)) }
            : it,
        ),
      }
    case 'notice':
      return { ...s, items: [...items, { kind: 'notice', id: `note-${input.runId}-${items.length}`, tone: 'info', text: e.text }] }
    case 'permission': {
      // events can cross: the answer may already be here, or the request drawn
      if (s.answered?.includes(e.id) || hasPermission(items, e.id)) return s
      pushCall(items, { id: `perm-${e.id}`, kind: 'permission', permissionId: e.id, name: e.tool, input: e.input ?? {}, status: 'asking', startedAt: at })
      return { ...s, items }
    }
    case 'permission_answered': {
      const status: ToolStatus = e.allowed ? 'allowed' : e.reason === undefined || e.reason === 'declined' ? 'declined' : 'cancelled'
      return {
        ...s,
        answered: [...(s.answered ?? []), e.id],
        // the shell's answer also replaces a card cancelled only here
        items: patchCard(items, e.id, (c) => c.status === 'asking' || !!c.localOnly, (c) => ({ ...c, status, endedAt: at, localOnly: undefined })),
      }
    }
    case 'done': {
      let next = settle(items, at)
      if (!e.ok) {
        const stopped = e.error === 'Stopped'
        // errors from the agent or the shell are shown as they come; only the ones made here have keys
        const key = stopped ? 'thread.stopped' : e.error === CLOSED_BEFORE_FINISH ? 'thread.closedBefore' : e.error ? undefined : 'thread.noAnswer'
        next = [
          ...next,
          {
            kind: 'notice',
            id: `done-${input.runId}`,
            tone: stopped ? 'info' : 'error',
            text: key ? tEn(key, { agent: s.agent }) : (e.error ?? ''),
            key,
            vars: key ? { agent: s.agent } : undefined,
          },
        ]
      }
      // events of an ended run are dropped (see the runId check), so the answered ids can go
      return { ...s, items: next, running: null, sessionId: e.sessionId ?? s.sessionId, lastDurationMs: e.durationMs, answered: undefined }
    }
  }
}

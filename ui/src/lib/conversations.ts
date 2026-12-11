import { tEn, type T } from '../i18n/core'
import type { AgentId, ChatScope } from '../bridge/types'
import { CLOSED_BEFORE_FINISH, emptyThread, hasRun, reduceThread, type ThreadInput, type ThreadState } from './thread'

/** One conversation the person has open; it stays open until they close it. */
export interface Conversation {
  id: string
  agentId: AgentId
  scope: ChatScope
  /** The project the agent works in; empty until the projects are known. */
  projectId: string
  thread: ThreadState
  /** What is typed in the composer and not sent yet. */
  draft: string
  createdAt: number
  /** Whether the last run used the real agent (false: a recorded preview). */
  live: boolean | null
}

export interface ConversationsState {
  list: Conversation[]
  activeId: string
}

export type ConversationPatch = Partial<Pick<Conversation, 'agentId' | 'scope' | 'projectId' | 'draft' | 'live'>>

let seq = 0
export function newConversation(scope: ChatScope, agentId: AgentId, projectId: string, now = Date.now()): Conversation {
  seq += 1
  return { id: `c-${now.toString(36)}-${seq}`, agentId, scope, projectId, thread: emptyThread(), draft: '', createdAt: now, live: null }
}

export function isBlank(c: Conversation): boolean {
  return c.thread.items.length === 0 && !c.thread.running
}

/** The sidebar title: the first thing the person asked. */
export function conversationTitle(c: Conversation, t: T = tEn): string {
  const first = c.thread.items.find((it) => it.kind === 'user')
  const text = first && first.kind === 'user' ? first.text.replace(/\s+/g, ' ').trim() : ''
  return text || t('conversation.new')
}

export type ConversationStatus = 'needs' | 'running' | 'idle'

export function conversationStatus(c: Conversation): ConversationStatus {
  if (!c.thread.running) return 'idle'
  const needs = c.thread.items.some((it) => it.kind === 'tools' && it.calls.some((t) => t.status === 'needs' || t.status === 'asking'))
  return needs ? 'needs' : 'running'
}

export function initialConversations(scope: ChatScope, agentId: AgentId, projectId = ''): ConversationsState {
  const c = newConversation(scope, agentId, projectId)
  return { list: [c], activeId: c.id }
}

/** Opens a blank conversation: the one already blank if there is one, else a new one. */
export function openBlank(s: ConversationsState, scope: ChatScope, agentId: AgentId, projectId: string): ConversationsState {
  const blank = s.list.find(isBlank)
  if (blank) return { list: s.list.map((c) => (c.id === blank.id ? { ...c, scope, agentId, projectId, draft: '' } : c)), activeId: blank.id }
  const c = newConversation(scope, agentId, projectId)
  return { list: [c, ...s.list], activeId: c.id }
}

/** Closes a conversation; when it was the one shown, the next one down (or a new blank one) takes its place. */
export function closeConversation(s: ConversationsState, id: string, scope: ChatScope, agentId: AgentId, projectId = ''): ConversationsState {
  const at = s.list.findIndex((c) => c.id === id)
  if (at < 0) return s
  const list = s.list.filter((c) => c.id !== id)
  if (s.activeId !== id) return { ...s, list }
  const next = list[Math.min(at, list.length - 1)]
  if (next) return { list, activeId: next.id }
  const c = newConversation(scope, agentId, projectId)
  return { list: [c], activeId: c.id }
}

/** Conversations that do not know their project yet (opened before the list loaded) go to the default one. */
export function adoptProject(s: ConversationsState, defaultProjectId: string): ConversationsState {
  if (!defaultProjectId || s.list.every((c) => c.projectId)) return s
  return { ...s, list: s.list.map((c) => (c.projectId ? c : { ...c, projectId: defaultProjectId })) }
}

export function patchConversation(s: ConversationsState, id: string, patch: ConversationPatch): ConversationsState {
  return { ...s, list: s.list.map((c) => (c.id === id ? { ...c, ...patch } : c)) }
}

export function dispatchThread(s: ConversationsState, id: string, input: ThreadInput): ConversationsState {
  return { ...s, list: s.list.map((c) => (c.id === id ? { ...c, thread: reduceThread(c.thread, input) } : c)) }
}

/** Sends a run's event to the conversation the run belongs to. */
export function routeChatEvent(s: ConversationsState, input: Extract<ThreadInput, { runId: string; event: unknown }>): ConversationsState {
  // a download may finish after its run ended: it still goes to the conversation that ran it
  const c =
    s.list.find((x) => x.thread.running === input.runId) ??
    (input.event.type === 'download' ? s.list.find((x) => hasRun(x.thread, input.runId)) : undefined)
  return c ? dispatchThread(s, c.id, input) : s
}

const KEY = 'bw-conversations'

/**
 * Conversations saved by an earlier window. A run that was going then is over now: it is ended with a
 * note, and a permission card still asking is cancelled. Conversations saved before projects existed
 * go to `defaultProjectId`.
 */
export function restore(raw: string | null, defaultProjectId: string, now = Date.now()): ConversationsState | null {
  if (!raw) return null
  try {
    const s = JSON.parse(raw) as ConversationsState
    if (!Array.isArray(s.list) || s.list.length === 0) return null
    const list = s.list.map((saved) => {
      const c = saved.projectId ? saved : { ...saved, projectId: defaultProjectId }
      if (!c.thread.running) return c
      const runId = c.thread.running
      const thread = reduceThread(c.thread, { runId, at: now, event: { type: 'done', ok: false, error: CLOSED_BEFORE_FINISH } })
      return { ...c, thread }
    })
    const activeId = list.some((c) => c.id === s.activeId) ? s.activeId : list[0].id
    return { list, activeId }
  } catch {
    return null
  }
}

export function load(defaultProjectId: string): ConversationsState | null {
  return restore(localStorage.getItem(KEY), defaultProjectId)
}

export function save(s: ConversationsState) {
  try {
    localStorage.setItem(KEY, JSON.stringify(s))
  } catch {
    // storage full or unavailable: the conversations stay open in this window only
  }
}

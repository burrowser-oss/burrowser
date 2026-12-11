import type { AgentInfo, BrowserView, IdentityView, RunOutcome, RunTrigger, TaskStatus, TaskView } from '../bridge/types'
import { tEn, type T } from '../i18n/core'
import { resolveScope } from './scope'
import { permissionKind } from './tools'

/** Pill class and words for a task status. */
export const TASK_PILL: Record<TaskStatus, string> = {
  needs_you: 'bw-pill bw-pill--needs',
  running: 'bw-pill bw-pill--working',
  waiting: 'bw-pill bw-pill--idle',
  done: 'bw-pill bw-pill--done',
  failed: 'bw-pill bw-pill--error',
  missed: 'bw-pill bw-pill--warning',
  stopped: 'bw-pill bw-pill--idle',
  idle: 'bw-pill bw-pill--idle',
}

/** Pill class and words (a key) for a run outcome. */
export const OUTCOME_PILL: Record<RunOutcome['status'], { cls: string; key: string }> = {
  running: { cls: 'bw-pill bw-pill--working', key: 'task.status.running' },
  done: { cls: 'bw-pill bw-pill--done', key: 'task.status.done' },
  needs_you: { cls: 'bw-pill bw-pill--needs', key: 'task.status.needsYou' },
  failed: { cls: 'bw-pill bw-pill--error', key: 'task.status.failed' },
  stopped: { cls: 'bw-pill bw-pill--idle', key: 'task.status.stopped' },
  missed: { cls: 'bw-pill bw-pill--warning', key: 'task.status.missed' },
}

/** Keys of the words for what started a run. */
export const TRIGGER_KEY: Record<RunTrigger, string> = {
  scheduled: 'task.trigger.scheduled',
  catch_up: 'task.trigger.catchUp',
  manual: 'task.trigger.manual',
  continue: 'task.trigger.continue',
}

/** The one task whose row gets the Glow button: the first Needs you task (the list is sorted, needs you first). */
export function glowTaskId(tasks: TaskView[]): string | null {
  return tasks.find((t) => t.status === 'needs_you' && t.lastRun?.outcome.status === 'needs_you')?.id ?? null
}

/** The identities a task may use, for the avatar stack. */
export function taskIdentities(t: Pick<TaskView, 'scope'>, ids: IdentityView[] | null): IdentityView[] {
  return resolveScope(t.scope, ids)
}

export function agentName(id: string, agents: AgentInfo[] | null): string {
  return agents?.find((a) => a.id === id)?.name ?? id
}

export function paused(t: Pick<TaskView, 'enabled' | 'schedule'>): boolean {
  return !t.enabled && t.schedule.kind !== 'manual'
}

/** The running browser of an identity, by the name a run record carries. */
export function browserFor(name: string, browsers: BrowserView[] | null): BrowserView | undefined {
  return browsers?.find((b) => b.identityName.toLowerCase() === name.toLowerCase())
}

/** What an answered or older permission request asked for, as one sentence (Claude Code's tool names). */
export function permissionAsked(agent: string, tool: string, t: T = tEn): string {
  switch (permissionKind(tool)) {
    case 'run':
      return t('task.permission.run', { agent })
    case 'change':
      return t('task.permission.change', { agent })
    case 'read':
      return t('task.permission.read', { agent })
    case 'use':
      return t('task.permission.use', { agent, tool })
  }
}

/** A permission request in the live run, like "Asks to run a command". */
export function asksTo(tool: string, t: T = tEn): string {
  switch (permissionKind(tool)) {
    case 'run':
      return t('task.live.asks.run')
    case 'change':
      return t('task.live.asks.change')
    case 'read':
      return t('task.live.asks.read')
    case 'use':
      return t('task.live.asks.use', { tool })
  }
}

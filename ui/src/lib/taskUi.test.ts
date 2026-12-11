import { describe, expect, it } from 'vitest'
import type { TaskStatus, TaskView } from '../bridge/types'
import { glowTaskId } from './taskUi'

function t(id: string, status: TaskStatus): TaskView {
  const needs = status === 'needs_you'
  return {
    id, name: id, prompt: 'p', agent: 'claude', scope: { kind: 'all' }, schedule: { kind: 'manual' }, enabled: true, notifyDone: true, projectId: 'p-default',
    createdAt: 0, lastDue: null, scheduleText: '', scheduleWhen: '', nextDue: null, status, runId: null,
    lastRun: needs ? { id: 'r', taskId: id, trigger: 'manual', startedAt: 0, endedAt: 1, outcome: { status: 'needs_you', kind: 'login', identity: 'Work', site: null }, summary: null, agentSession: null, costUsd: null } : null,
  }
}

describe('glowTaskId', () => {
  it('picks only the first Needs you task', () => {
    expect(glowTaskId([t('a', 'needs_you'), t('b', 'needs_you'), t('c', 'done')])).toBe('a')
  })
  it('is null without a Needs you task', () => {
    expect(glowTaskId([t('c', 'done')])).toBeNull()
    expect(glowTaskId([])).toBeNull()
  })
})

describe('task words', () => {
  it('has every key in English', async () => {
    const { en } = await import('../i18n/core')
    const { OUTCOME_PILL, TRIGGER_KEY, asksTo, permissionAsked } = await import('./taskUi')
    for (const p of Object.values(OUTCOME_PILL)) expect(en[p.key]).toBeTruthy()
    for (const k of Object.values(TRIGGER_KEY)) expect(en[k]).toBeTruthy()
    expect(permissionAsked('Claude Code', 'Bash')).toBe('Claude Code wants to run a command.')
    expect(permissionAsked('Claude Code', 'WebFetch')).toBe('Claude Code wants to use WebFetch.')
    expect(asksTo('Edit')).toBe('Asks to change a file')
  })
})

describe('permissionKind', () => {
  it('sorts Claude Code tools the same way everywhere', async () => {
    const { permissionKind } = await import('./tools')
    const { asksTo, permissionAsked } = await import('./taskUi')
    expect(['Bash', 'Edit', 'Write', 'MultiEdit', 'NotebookEdit', 'Read', 'Glob'].map(permissionKind)).toEqual(['run', 'change', 'change', 'change', 'change', 'read', 'use'])
    expect(permissionAsked('Claude Code', 'NotebookEdit')).toBe('Claude Code wants to change a file.')
    expect(asksTo('Read')).toBe('Asks to read a file')
    expect(asksTo('Glob')).toBe('Asks to use Glob')
  })
})

import { describe, expect, it } from 'vitest'
import { canSaveAsTask, taskDraft, taskNameFrom } from './saveAsTask'
import { emptyThread, type Item, type ThreadState } from './thread'

const user = (id: string, text: string): Item => ({ kind: 'user', id, text, at: 0, runId: id })
const agent: Item = { kind: 'agent', id: 'a', text: 'ok', at: 0, agent: 'Claude Code' }

function thread(items: Item[], over: Partial<ThreadState> = {}): ThreadState {
  return { ...emptyThread(), items, lastDurationMs: 1000, ...over }
}

describe('taskNameFrom', () => {
  it('keeps a short message whole', () => {
    expect(taskNameFrom('Check my inbox')).toBe('Check my inbox')
  })
  it('cuts at a word boundary within 40 characters, without an ellipsis', () => {
    expect(taskNameFrom('Check my LinkedIn inbox and draft replies to recruiters')).toBe('Check my LinkedIn inbox and draft')
  })
  it('keeps a word that ends exactly at 40', () => {
    const t = `${'a'.repeat(38)} b`
    expect(taskNameFrom(`${t} more`)).toBe(t)
  })
  it('hard cuts a single long word', () => {
    expect(taskNameFrom('x'.repeat(60))).toBe('x'.repeat(40))
  })
  it('collapses whitespace', () => {
    expect(taskNameFrom('  Check   my\ninbox  ')).toBe('Check my inbox')
  })
})

describe('taskDraft', () => {
  it('joins all user messages with a blank line', () => {
    const d = taskDraft([user('1', 'First'), agent, user('2', 'Second')])
    expect(d.prompt).toBe('First\n\nSecond')
    expect(d.name).toBe('First')
  })
})

describe('canSaveAsTask', () => {
  it('is true under a finished ok turn', () => {
    expect(canSaveAsTask(thread([user('1', 'a'), agent]))).toBe(true)
  })
  it('is false while running, before any run ended, and after a failed or stopped run', () => {
    expect(canSaveAsTask(thread([user('1', 'a')], { running: 'r' }))).toBe(false)
    expect(canSaveAsTask(thread([user('1', 'a')], { lastDurationMs: undefined }))).toBe(false)
    expect(canSaveAsTask(thread([user('1', 'a'), { kind: 'notice', id: 'done-1', tone: 'error', text: 'x' }]))).toBe(false)
    expect(canSaveAsTask(thread([user('1', 'a'), { kind: 'notice', id: 'done-1', tone: 'info', text: 'Stopped' }]))).toBe(false)
    expect(canSaveAsTask(thread([user('1', 'a'), { kind: 'notice', id: 'mcp-1', tone: 'error', text: 'No tools' }]))).toBe(false)
  })
  it('is false with no user message', () => {
    expect(canSaveAsTask(thread([]))).toBe(false)
  })
})

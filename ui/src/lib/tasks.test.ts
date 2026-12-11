import { describe, expect, it } from 'vitest'
import type { TaskStatus, TaskView } from '../bridge/types'
import { needsLine, sortTasks, statusText } from './tasks'

function view(name: string, status: TaskStatus, nextDue: number | null): TaskView {
  return {
    id: name,
    name,
    prompt: 'p',
    agent: 'claude',
    scope: { kind: 'all' },
    schedule: { kind: 'manual' },
    enabled: true,
    notifyDone: true, projectId: 'p-default',
    createdAt: 0,
    lastDue: null,
    scheduleText: '',
    scheduleWhen: '',
    nextDue,
    status,
    lastRun: null,
    runId: null,
  }
}

describe('sortTasks', () => {
  it('puts needs_you, running, waiting first, then by next due with none last', () => {
    const list = [
      view('late', 'done', 300),
      view('none', 'idle', null),
      view('wait', 'waiting', 50),
      view('soon', 'failed', 100),
      view('run', 'running', 999),
      view('need', 'needs_you', null),
    ]
    expect(sortTasks(list).map((t) => t.name)).toEqual(['need', 'run', 'wait', 'soon', 'late', 'none'])
  })

  it('breaks ties by name and does not mutate the input', () => {
    const list = [view('b', 'idle', null), view('a', 'idle', null), view('d', 'done', 5), view('c', 'done', 5)]
    expect(sortTasks(list).map((t) => t.name)).toEqual(['c', 'd', 'a', 'b'])
    expect(list[0].name).toBe('b')
  })
})

describe('statusText', () => {
  it('words every status', () => {
    expect(statusText('needs_you')).toBe('Needs you')
    expect(statusText('running')).toBe('Working')
    expect(statusText('waiting')).toBe('Waiting to start')
    expect(statusText('done')).toBe('Done')
    expect(statusText('failed')).toBe("Didn't finish")
    expect(statusText('missed')).toBe('Missed')
    expect(statusText('stopped')).toBe('Stopped')
    expect(statusText('idle')).toBe('Not run yet')
  })
})

describe('needsLine', () => {
  it('words each kind', () => {
    expect(needsLine({ kind: 'login', identity: 'Work', site: 'linkedin.com' })).toBe('Sign in to linkedin.com in Work, then continue.')
    expect(needsLine({ kind: 'captcha', identity: 'Shop', site: 'store.example.com' })).toBe('Check store.example.com in Shop, then continue.')
    expect(needsLine({ kind: 'payment', identity: 'Shop', site: 'store.example.com' })).toBe('Confirm the payment on store.example.com yourself.')
    expect(needsLine({ kind: 'posting', identity: 'Work', site: 'reddit.com' })).toBe('Post on reddit.com yourself.')
    expect(needsLine({ kind: 'login', identity: 'Work', site: null })).toBe('Sign in to the site in Work, then continue.')
    expect(needsLine({ kind: 'signin', identity: '', site: null })).toBe('Sign in to Burrowser, then continue.')
  })

  it('says what the agent asked for in a manual handoff, on one line', () => {
    const m = (site: string | null, note?: string | null) => needsLine({ kind: 'manual', identity: 'Shop', site, note })
    expect(m('store.example', 'Pick a delivery slot')).toBe('Shop needs you on store.example: Pick a delivery slot.')
    expect(m('store.example', 'Is this the right size?')).toBe('Shop needs you on store.example: Is this the right size?')
    expect(m(null, 'Approve the\nnew address.')).toBe('Shop needs you: Approve the new address.')
    expect(m('store.example')).toBe('Shop needs you on store.example.')
    expect(m(null, '  ')).toBe('Shop needs you.')
  })

  it('words a permission request like the shell does', () => {
    expect(needsLine({ kind: 'permission', identity: '', site: null, note: 'Claude wants to run: ls' })).toBe('Claude wants to run: ls. Allow or decline it.')
    expect(needsLine({ kind: 'permission', identity: '', site: null })).toBe('Claude wants to do something that needs your OK. Allow or decline it.')
  })
})

describe('task text in another language', () => {
  // a stub catalog: every key shows as [key] with its variables, so the test sees what was asked for
  const tr = (key: string, vars?: Record<string, string | number>) => `[${key}${vars ? ` ${Object.values(vars).join('|')}` : ''}]`
  it('asks for whole sentences', () => {
    expect(statusText('failed', tr)).toBe('[task.status.failed]')
    expect(needsLine({ kind: 'login', identity: 'Work', site: 'x.com' }, tr)).toBe('[task.needs.login x.com|Work]')
    expect(needsLine({ kind: 'manual', identity: 'Shop', site: null, note: 'Pick a slot' }, tr)).toBe('[task.needs.manualNote Shop|[task.needs.sentence Pick a slot]]')
  })
  it('keeps a note that already ends a sentence, also in CJK', () => {
    expect(needsLine({ kind: 'manual', identity: 'Shop', site: null, note: '\u78ba\u8a8d\u3057\u3066\u304f\u3060\u3055\u3044\u3002' }, tr)).toBe('[task.needs.manualNote Shop|\u78ba\u8a8d\u3057\u3066\u304f\u3060\u3055\u3044\u3002]')
  })
})

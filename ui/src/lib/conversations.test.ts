import { describe, expect, it } from 'vitest'
import { ALL } from './scope'
import { adoptProject, closeConversation, conversationStatus, conversationTitle, dispatchThread, initialConversations, openBlank, restore, routeChatEvent } from './conversations'

const user = (runId: string, text: string) => ({ kind: 'user' as const, id: `u-${runId}`, text, at: 1, runId, agent: 'Claude Code', identity: 'All profiles' })

describe('conversations', () => {
  it('reuses the blank conversation instead of making another', () => {
    const s = initialConversations(ALL, 'claude')
    const again = openBlank(s, ALL, 'claude', 'p-default')
    expect(again.list).toHaveLength(1)
    expect(again.activeId).toBe(s.activeId)
  })

  it('routes run events to the conversation that started the run', () => {
    let s = initialConversations(ALL, 'claude')
    const a = s.activeId
    s = dispatchThread(s, a, user('r1', 'first'))
    s = openBlank(s, ALL, 'claude', 'p-default')
    const b = s.activeId
    s = dispatchThread(s, b, user('r2', 'second'))
    s = routeChatEvent(s, { runId: 'r1', at: 2, event: { type: 'text', id: 't', text: 'hi' } })
    expect(s.list.find((c) => c.id === a)!.thread.items).toHaveLength(2)
    expect(s.list.find((c) => c.id === b)!.thread.items).toHaveLength(1)
    expect(conversationTitle(s.list.find((c) => c.id === b)!)).toBe('second')
  })

  it('routes a download to the conversation of its run even after the run ended', () => {
    let s = initialConversations(ALL, 'claude')
    const a = s.activeId
    s = dispatchThread(s, a, user('r1', 'first'))
    s = routeChatEvent(s, { runId: 'r1', at: 2, event: { type: 'done', ok: true } })
    s = openBlank(s, ALL, 'claude', 'p-default')
    s = routeChatEvent(s, { runId: 'r1', at: 3, event: { type: 'download', path: '/p/downloads/a b.pdf' } })
    const items = s.list.find((c) => c.id === a)!.thread.items
    expect(items[items.length - 1]).toMatchObject({ kind: 'download', name: 'a b.pdf' })
  })

  it('shows the next conversation when the shown one is closed, or a blank one when none is left', () => {
    let s = initialConversations(ALL, 'claude')
    const a = s.activeId
    s = dispatchThread(s, a, user('r1', 'first'))
    s = openBlank(s, ALL, 'claude', 'p-default')
    const b = s.activeId
    s = closeConversation(s, b, ALL, 'claude')
    expect(s.activeId).toBe(a)
    s = closeConversation(s, a, ALL, 'claude')
    expect(s.list).toHaveLength(1)
    expect(s.list[0].thread.items).toHaveLength(0)
  })

  it('ends a run that was going when the window closed', () => {
    let s = initialConversations(ALL, 'claude')
    s = dispatchThread(s, s.activeId, user('r1', 'first'))
    const back = restore(JSON.stringify(s), 'p-default')!
    expect(back.list[0].thread.running).toBeNull()
    expect(back.list[0].thread.items.at(-1)).toMatchObject({ kind: 'notice', tone: 'error' })
    expect(restore('not json', 'p-default')).toBeNull()
  })

  it('restore puts old conversations in the default project', () => {
    let s = initialConversations(ALL, 'claude', 'p-game2')
    s = dispatchThread(s, s.activeId, user('r1', 'first'))
    s = dispatchThread(s, s.activeId, { runId: 'r1', at: 2, event: { type: 'done', ok: true } })
    // saved by a build from before projects: no projectId on the conversation
    const old = { ...s, list: s.list.map(({ projectId: _p, ...c }) => c) }
    const back = restore(JSON.stringify(old), 'p-default')!
    expect(back.list[0].projectId).toBe('p-default')
    // one that has a project keeps it
    expect(restore(JSON.stringify(s), 'p-default')!.list[0].projectId).toBe('p-game2')
  })

  it('a pending permission is cancelled on restore', () => {
    let s = initialConversations(ALL, 'claude', 'p-default')
    s = dispatchThread(s, s.activeId, user('r1', 'count files'))
    s = dispatchThread(s, s.activeId, { runId: 'r1', at: 2, event: { type: 'permission', id: 'q1', tool: 'Bash', input: { command: 'ls ~' } } })
    const back = restore(JSON.stringify(s), 'p-default')!
    const tools = back.list[0].thread.items.find((i) => i.kind === 'tools')
    if (!tools || tools.kind !== 'tools') throw new Error('no tools item')
    expect(tools.calls[0]).toMatchObject({ kind: 'permission', status: 'cancelled' })
    expect(back.list[0].thread.running).toBeNull()
  })

  it('asking counts as needs', () => {
    let s = initialConversations(ALL, 'claude', 'p-default')
    s = dispatchThread(s, s.activeId, user('r1', 'count files'))
    expect(conversationStatus(s.list[0])).toBe('running')
    s = dispatchThread(s, s.activeId, { runId: 'r1', at: 2, event: { type: 'permission', id: 'q1', tool: 'Bash', input: { command: 'ls ~' } } })
    expect(conversationStatus(s.list[0])).toBe('needs')
    s = dispatchThread(s, s.activeId, { runId: 'r1', at: 3, event: { type: 'permission_answered', id: 'q1', allowed: true } })
    expect(conversationStatus(s.list[0])).toBe('running')
  })

  it('a new blank conversation takes the project it is opened in', () => {
    let s = initialConversations(ALL, 'claude', 'p-default')
    s = openBlank(s, ALL, 'claude', 'p-game2')
    expect(s.list).toHaveLength(1)
    expect(s.list[0].projectId).toBe('p-game2')
  })

  it('conversations opened before the project list loads join the default project once it is known', () => {
    // what the app does: load with no default id yet, then adopt it when projectsList answers
    let s = initialConversations(ALL, 'claude', 'p-game2')
    s = dispatchThread(s, s.activeId, user('r1', 'first'))
    s = dispatchThread(s, s.activeId, { runId: 'r1', at: 2, event: { type: 'done', ok: true } })
    const old = { ...s, list: s.list.map(({ projectId: _p, ...c }) => c) }
    const loaded = restore(JSON.stringify(old), '')!
    expect(loaded.list[0].projectId).toBe('')
    const adopted = adoptProject(loaded, 'p-default')
    expect(adopted.list[0].projectId).toBe('p-default')
    // conversations that know their project keep it, and a fresh window adopts too
    expect(adoptProject(s, 'p-default')).toBe(s)
    expect(adoptProject(initialConversations(ALL, 'claude'), 'p-default').list[0].projectId).toBe('p-default')
    // no default id yet: nothing changes
    expect(adoptProject(loaded, '')).toBe(loaded)
  })
})

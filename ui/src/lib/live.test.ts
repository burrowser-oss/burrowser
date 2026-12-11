import { describe, expect, it } from 'vitest'
import type { BrowserView } from '../bridge/types'
import { browserFor, followed, frameState, frameWidth, lastActivity, IDLE_AFTER_RUN_MS, liveWanted, shownSession, touchOf, touches } from './live'
import { emptyThread, reduceThread, type Item, type ThreadState, type ToolCall } from './thread'

const b = (sessionId: string, identityName: string, p: Partial<BrowserView> = {}): BrowserView => ({
  sessionId,
  identityId: `i-${identityName}`,
  identityName,
  tone: 0,
  shown: false,
  openedBy: { kind: 'agent' },
  status: 'working',
  startedAt: 0,
  ...p,
})

const call = (id: string, name: string, input: Record<string, unknown>, status: ToolCall['status'] = 'done', output?: string): ToolCall => ({
  id,
  name: `mcp__burrowser__${name}`,
  input,
  status,
  output,
  startedAt: 0,
})

const open = (id: string, identity: string, sid: string) => call(id, 'open_profile', { profile: identity }, 'done', JSON.stringify({ sessionId: sid, profile: identity }))
const tools = (...calls: ToolCall[]): Item => ({ kind: 'tools', id: `g-${calls[0].id}`, calls })

describe('which browser a tool call touched', () => {
  it('reads the session of an open from its result, and of other actions from their input', () => {
    expect(touchOf(open('a', 'Work', 's1'))).toEqual({ callId: 'a', open: true, sessionId: 's1', identity: 'Work' })
    expect(touchOf(call('b', 'navigate', { sessionId: 's1', url: 'https://x' }, 'running'))).toEqual({ callId: 'b', open: false, sessionId: 's1' })
    expect(touchOf(call('c', 'click', { sessionId: 's2', selector: 'a' }))).toMatchObject({ sessionId: 's2' })
    expect(touchOf(call('d', 'request_human', { sessionId: 's2', reason: 'x' }, 'needs'))).toMatchObject({ sessionId: 's2' })
  })

  it('ignores opens that have not succeeded, failed actions and tools without a browser', () => {
    expect(touchOf(call('a', 'open_profile', { profile: 'Work' }, 'running'))).toBeNull()
    expect(touchOf(call('a', 'open_profile', { profile: 'Work' }, 'error', 'refused'))).toBeNull()
    expect(touchOf(call('b', 'navigate', { sessionId: 's1' }, 'error'))).toBeNull()
    expect(touchOf(call('c', 'list_profiles', {}))).toBeNull()
    expect(touchOf(call('d', 'Bash', { sessionId: 's1' }))).toBeNull()
  })

  it('names the identity asked for when the result is not JSON', () => {
    expect(touchOf(call('a', 'open_profile', { profile: 'Shop' }, 'done', 'ok'))).toEqual({ callId: 'a', open: true, sessionId: undefined, identity: 'Shop' })
  })

  it('finds the browser by session, else by identity name among the browsers its runs used', () => {
    const list = [b('s-person', 'Work', { runIds: [] }), b('s-work', 'Work', { runIds: ['r1'] }), b('s-shop', 'Shop')]
    expect(browserFor({ sessionId: 's-shop' }, list, ['r1'])?.identityName).toBe('Shop')
    expect(browserFor({ sessionId: 's1', identity: 'work' }, list, ['r1'])?.sessionId).toBe('s-work')
    // never the person's own browser of the same identity
    expect(browserFor({ identity: 'work' }, list, ['r9'])).toBeUndefined()
    expect(browserFor({ sessionId: 'gone' }, list, ['r1'])).toBeUndefined()
  })
})

describe('which browser the panel follows', () => {
  const list = [b('s1', 'Work'), b('s2', 'Shop')]

  it('shows no browser before the agent opened one', () => {
    expect(followed([], list, []).latest).toBeNull()
    expect(followed([tools(call('a', 'open_profile', { profile: 'Work' }, 'running'))], list, []).sessions).toEqual([])
  })

  it('follows the browser the agent touched last, across both identities', () => {
    const items = [tools(open('a', 'Work', 's1'), call('b', 'navigate', { sessionId: 's1' }), open('c', 'Shop', 's2'), call('d', 'click', { sessionId: 's1' }))]
    const f = followed(items, list, [])
    expect(f.latest).toBe('s1')
    expect(f.sessions.map((s) => s.sessionId)).toEqual(['s1', 's2'])
    expect(f.lastOpen).toBe('c')
  })

  it('drops browsers that closed', () => {
    const items = [tools(open('a', 'Work', 's1'), open('b', 'Shop', 's2'))]
    expect(followed(items, [list[0]], []).sessions.map((s) => s.sessionId)).toEqual(['s1'])
    expect(followed(items, [], []).latest).toBeNull()
  })

  it('keeps the person pick until the agent opens an identity again', () => {
    const before = [tools(open('a', 'Work', 's1'), open('b', 'Shop', 's2'))]
    const f1 = followed(before, list, [])
    expect(shownSession(f1, null)).toBe('s2')
    const pick = { sessionId: 's1', afterOpen: f1.lastOpen }
    // the agent keeps working in Shop: the pick holds
    const f2 = followed([...before, tools(call('c', 'navigate', { sessionId: 's2' }))], list, [])
    expect(shownSession(f2, pick)).toBe('s1')
    // a new open ends it, even of an identity already open
    const f3 = followed([...before, tools(open('d', 'Shop', 's2'))], list, [])
    expect(shownSession(f3, pick)).toBe('s2')
  })

  it('forgets a pick whose browser closed', () => {
    const items = [tools(open('a', 'Work', 's1'), open('b', 'Shop', 's2'))]
    const f = followed(items, [list[1]], [])
    expect(shownSession(f, { sessionId: 's1', afterOpen: 'b' })).toBe('s2')
  })

  it('follows an agent without tool calls through the browsers its runs opened or used, not by agent name', () => {
    const list2 = [
      b('s1', 'Work', { agent: 'OpenClaw', runIds: ['r1'], startedAt: 1 }),
      b('s2', 'Shop', { agent: 'OpenClaw', runIds: ['elsewhere'] }),
      b('s3', 'Home', { runIds: ['r0', 'r1'], startedAt: 2 }),
    ]
    expect(followed([], list2, ['r1']).sessions.map((x) => x.sessionId)).toEqual(['s3', 's1'])
    expect(followed([], list2, ['r2']).latest).toBeNull()
  })

  it('works on a thread built from chat events', () => {
    let s: ThreadState = emptyThread()
    const at = 1
    s = reduceThread(s, { kind: 'user', id: 'u', text: 'go', at, runId: 'r', agent: 'Claude Code', identity: 'All profiles' })
    s = reduceThread(s, { runId: 'r', at, event: { type: 'tool', id: 't1', name: 'mcp__burrowser__open_profile', input: { profile: 'Work' } } })
    expect(followed(s.items, list, ['r']).latest).toBeNull()
    s = reduceThread(s, { runId: 'r', at, event: { type: 'tool_result', id: 't1', ok: true, output: '{"sessionId":"s1","profile":"Work"}' } })
    expect(touches(s.items)).toHaveLength(1)
    expect(followed(s.items, list, ['r']).latest).toBe('s1')
  })
})

describe('when frames flow', () => {
  const base = { panelVisible: true, windowVisible: true, running: false, needs: false, endedAt: null, now: 100_000 }

  it('only while the panel and the window are visible', () => {
    expect(liveWanted({ ...base, running: true })).toBe(true)
    expect(liveWanted({ ...base, running: true, panelVisible: false })).toBe(false)
    expect(liveWanted({ ...base, running: true, windowVisible: false })).toBe(false)
  })

  it('while the run goes, the person is needed, or for 30 s after the run', () => {
    expect(liveWanted(base)).toBe(false)
    expect(liveWanted({ ...base, needs: true })).toBe(true)
    expect(liveWanted({ ...base, endedAt: base.now - IDLE_AFTER_RUN_MS + 1 })).toBe(true)
    expect(liveWanted({ ...base, endedAt: base.now - IDLE_AFTER_RUN_MS })).toBe(false)
  })

  it('asks for the panel width in device pixels', () => {
    expect(frameWidth(330, 2)).toBe(704)
    expect(frameWidth(330, 1)).toBe(384)
    expect(frameWidth(50, 1)).toBe(192)
    expect(frameWidth(2000, 3)).toBe(1600)
  })
})

describe('what the picture can claim', () => {
  const p = { wanted: true, startedAt: 0, lastScreencastAt: null, lastCaptureAt: null, changedAt: null, activityAt: 0, now: 10_000 }

  it('is live only while screencast frames arrive', () => {
    expect(frameState({ ...p, lastScreencastAt: 9_000, changedAt: 9_000 }).kind).toBe('live')
    expect(frameState({ ...p, lastScreencastAt: 5_000, changedAt: 5_000 })).toEqual({ kind: 'updated', ageS: 5 })
  })

  it('never calls captures live: they say how old they are', () => {
    expect(frameState({ ...p, lastCaptureAt: 9_800, changedAt: 9_800 })).toEqual({ kind: 'updated', ageS: 0 })
    expect(frameState({ ...p, lastCaptureAt: 7_000, changedAt: 7_000 })).toEqual({ kind: 'updated', ageS: 3 })
  })

  it('is stale when the picture did not change although the agent acted since', () => {
    // captures keep coming, all the same picture as at 2 s; the agent clicked at 6 s
    const s = { ...p, lastCaptureAt: 9_900, changedAt: 2_000 }
    expect(frameState({ ...s, activityAt: 6_000 }).kind).toBe('stale')
    // just after the click the page may still be loading
    expect(frameState({ ...s, activityAt: 9_000 }).kind).toBe('updated')
    expect(frameState({ ...s, activityAt: 1_000 }).kind).toBe('updated')
    // screencast frames came: the page is drawn, the step just changed nothing visible
    expect(frameState({ ...s, activityAt: 6_000, lastScreencastAt: 2_000 }).kind).toBe('updated')
  })

  it('is stale when no picture came at all, connecting before that, paused when not wanted', () => {
    expect(frameState({ ...p, startedAt: 9_000 }).kind).toBe('connecting')
    expect(frameState({ ...p, startedAt: 2_000 }).kind).toBe('stale')
    expect(frameState({ ...p, wanted: false, lastScreencastAt: 9_900 }).kind).toBe('paused')
  })

  it('times the agent by its last navigate, click or fill in that browser', () => {
    const list = [b('s1', 'Work'), b('s2', 'Shop')]
    const c = (id: string, name: string, sid: string, at: number, endedAt?: number): ToolCall => ({ ...call(id, name, { sessionId: sid }), startedAt: at, endedAt })
    const items = [tools(c('a', 'click', 's1', 100, 300), c('b', 'read_page', 's1', 500, 900), c('d', 'navigate', 's2', 700))]
    expect(lastActivity(items, list[0], list, [])).toBe(300)
    expect(lastActivity(items, list[1], list, [])).toBe(700)
  })
})

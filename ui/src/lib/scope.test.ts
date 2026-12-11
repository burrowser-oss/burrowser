import { afterEach, describe, expect, it, vi } from 'vitest'
import { ALL, allGroups, inGroup, isPicked, limitNote, onlyIdentity, resolveScope, scopeLabel, scopeProblem, toggleIdentity } from './scope'
import { describeTool } from './tools'
import type { IdentityView } from '../bridge/types'

const id = (i: string, name: string, groups: string[] = []): IdentityView => ({ id: i, name, groups, createdAt: 1, tone: 0, status: 'idle' })
const IDS = [id('w', 'Work', ['Jobs']), id('s', 'Shop', ['home']), id('p', 'Personal', ['Home', 'jobs']), id('r', 'Research')]

describe('chat scope', () => {
  it('starts with all identities', () => {
    expect(ALL).toEqual({ kind: 'all' })
    expect(scopeLabel(ALL, IDS)).toBe('All profiles')
    expect(resolveScope(ALL, IDS).map((i) => i.name)).toEqual(['Work', 'Shop', 'Personal', 'Research'])
  })

  it('labels a group, one identity and several', () => {
    expect(scopeLabel({ kind: 'group', name: 'Home' }, IDS)).toBe('Group: Home')
    expect(scopeLabel({ kind: 'identities', ids: ['s'] }, IDS)).toBe('Shop')
    expect(scopeLabel({ kind: 'identities', ids: ['s', 'w', 'p'] }, IDS)).toBe('3 profiles')
    // an identity deleted since it was picked no longer counts
    expect(scopeLabel({ kind: 'identities', ids: ['s', 'gone'] }, IDS)).toBe('Shop')
    expect(scopeLabel({ kind: 'identities', ids: ['gone'] }, IDS)).toBe('No profiles')
  })

  it('resolves groups case-insensitively, in list order', () => {
    expect(resolveScope({ kind: 'group', name: 'HOME' }, IDS).map((i) => i.id)).toEqual(['s', 'p'])
    expect(resolveScope({ kind: 'identities', ids: ['p', 'w'] }, IDS).map((i) => i.id)).toEqual(['w', 'p'])
    expect(inGroup(IDS, 'jobs').map((i) => i.name)).toEqual(['Work', 'Personal'])
    expect(resolveScope(ALL, null)).toEqual([])
  })

  it('lists each group once, sorted', () => {
    expect(allGroups(IDS)).toEqual(['home', 'Jobs'])
    expect(allGroups([id('x', 'X')])).toEqual([])
    expect(allGroups(null)).toEqual([])
  })

  it('blocks sending when the scope holds no identity', () => {
    expect(scopeProblem(ALL, IDS)).toBeNull()
    expect(scopeProblem(ALL, [])).toBe('Make a profile first. Your agent needs one to work in.')
    expect(scopeProblem({ kind: 'group', name: 'Travel' }, IDS)).toBe('No profile is in the group Travel any more. Pick other profiles for this conversation.')
    expect(scopeProblem({ kind: 'identities', ids: [] }, IDS)).toBe('Pick at least one profile for this conversation.')
    expect(scopeProblem({ kind: 'identities', ids: ['gone'] }, IDS)).toMatch(/^The profiles you picked no longer exist/)
  })

  it('checks identities one by one and goes back to all when none is left', () => {
    let s = toggleIdentity(ALL, 's')
    expect(s).toEqual({ kind: 'identities', ids: ['s'] })
    expect(isPicked(s, 's')).toBe(true)
    s = toggleIdentity(s, 'w')
    expect(s).toEqual({ kind: 'identities', ids: ['s', 'w'] })
    s = toggleIdentity(s, 's')
    expect(s).toEqual({ kind: 'identities', ids: ['w'] })
    expect(toggleIdentity(s, 'w')).toEqual(ALL)
    // from a group, a check starts a new limit
    expect(toggleIdentity({ kind: 'group', name: 'home' }, 'r')).toEqual({ kind: 'identities', ids: ['r'] })
    expect(isPicked({ kind: 'group', name: 'home' }, 's')).toBe(false)
    expect(isPicked(ALL, 's')).toBe(false)
  })

  it('knows when exactly one identity is in reach', () => {
    expect(onlyIdentity({ kind: 'identities', ids: ['s'] }, IDS)?.name).toBe('Shop')
    expect(onlyIdentity({ kind: 'group', name: 'Jobs' }, IDS)).toBeNull()
    expect(onlyIdentity(ALL, [id('w', 'Work')])?.name).toBe('Work')
  })

  it('says a limit is only a guide for agents that can read files', () => {
    const limited = { kind: 'group', name: 'Home' } as const
    expect(limitNote(limited, 'codex', 'Codex')).toBe('Codex can read files on this computer, so this limit is a guide for it, not a lock.')
    expect(limitNote({ kind: 'identities', ids: ['s'] }, 'hermes', 'Hermes')).toMatch(/^Hermes can read files/)
    expect(limitNote(ALL, 'codex', 'Codex')).toBeNull()
    expect(limitNote(limited, 'claude', 'Claude Code')).toBeNull()
    expect(limitNote(limited, 'opencode', 'OpenCode')).toBeNull()
  })

  it('describes the list_profiles tool', () => {
    expect(describeTool('mcp__burrowser__list_profiles', {})).toMatchObject({ line: 'List profiles it may use', icon: 'identity' })
  })
})

describe('the mock bridge with groups and scopes', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
  })

  async function mockFor(scenario: string) {
    vi.stubGlobal('location', { search: `?scenario=${scenario}&fast` })
    const { mockApi } = await import('../bridge/mock')
    return mockApi()
  }

  it('has identities in groups and saves group edits', async () => {
    const api = await mockFor('identities')
    const ids = await api.identities()
    expect(allGroups(ids)).toEqual(['Home', 'Jobs'])
    const shop = ids.find((i) => i.name === 'Shop')!
    const d = await api.identitySetGroups(shop.id, [' Home ', 'home', 'Errands', ''])
    expect(d.groups).toEqual(['Home', 'Errands'])
    expect((await api.identities()).find((i) => i.id === shop.id)?.groups).toEqual(['Home', 'Errands'])
  })

  it('starts the chat-scope scenario limited to a group and refuses an empty scope', async () => {
    const api = await mockFor('chat-scope')
    expect(api.mock.scope).toEqual({ kind: 'group', name: 'Home' })
    await expect(api.chatSend({ agentId: 'claude', scope: { kind: 'group', name: 'Nobody' }, projectId: 'p-default', prompt: 'hi' })).rejects.toMatchObject({ code: 'empty_scope' })
  })

  it('marks only the identity the agent opens as working', async () => {
    const api = await mockFor('chat-empty')
    const seen: IdentityView[][] = []
    api.on('bw://identities', (l) => seen.push(l))
    await api.chatSend({ agentId: 'claude', scope: { kind: 'group', name: 'Home' }, projectId: 'p-default', prompt: 'hi' })
    await vi.waitFor(() => expect(seen.some((l) => l.find((i) => i.name === 'Shop')?.agent === 'Claude Code')).toBe(true), { timeout: 3000 })
    const at = seen.find((l) => l.find((i) => i.name === 'Shop')?.agent === 'Claude Code')!
    // Personal is in the scope but was not opened; Work is outside it
    expect(at.find((i) => i.name === 'Personal')?.agent ?? null).toBeNull()
    expect(at.find((i) => i.name === 'Work')?.agent ?? null).toBeNull()
  })
})

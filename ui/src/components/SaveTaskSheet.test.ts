import { describe, expect, it, vi } from 'vitest'
import { newTaskInput, taskAgents } from './SaveTaskSheet'

vi.mock('../bridge', () => ({ api: {} }))
vi.mock('../store', () => ({ useApp: () => ({}) }))
vi.mock('../projectsStore', () => ({ useProjects: () => ({}) }))

const claude = { id: 'claude' as const, name: 'Claude Code', chat: 'ready' as const, installed: false }
const codex = { id: 'codex' as const, name: 'Codex', chat: 'ready' as const, installed: true }
const desktop = { id: 'claude-desktop' as const, name: 'Claude Desktop', chat: 'external' as const, installed: true }

describe('agents of a task', () => {
  it('offers only installed agents that can run a task', () => {
    expect(taskAgents([claude, codex, desktop], 'codex').map((a) => a.id)).toEqual(['codex'])
  })
  it('keeps the agent the task already has', () => {
    expect(taskAgents([claude, codex, desktop], 'claude').map((a) => a.id)).toEqual(['claude', 'codex'])
  })
  it('starts a new task with an installed agent', () => {
    expect(newTaskInput([claude, codex]).agentId).toBe('codex')
    expect(newTaskInput([claude]).agentId).toBe('claude')
  })
})

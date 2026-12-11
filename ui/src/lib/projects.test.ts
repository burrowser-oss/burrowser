import { describe, expect, it } from 'vitest'
import type { ProjectView } from '../bridge/types'
import { ALL } from './scope'
import { newConversation } from './conversations'
import { groupConversations, projectFor, projectLabel, removeProjectText, taskProjectId } from './projects'

const p = (id: string, isDefault = false): ProjectView => ({ id, name: id, path: `/Users/demo/${id}`, createdAt: 1, isDefault, missing: false })
const projects = [p('p-default', true), p('p-game2'), p('p-seo')]

describe('groupConversations', () => {
  it('groups conversations under their projects', () => {
    const a = newConversation(ALL, 'claude', 'p-game2', 2)
    const b = newConversation(ALL, 'claude', 'p-default', 3)
    const c = newConversation(ALL, 'claude', 'p-game2', 4)
    const g = groupConversations(projects, [c, b, a])
    expect(g.map((x) => x.project.id)).toEqual(['p-default', 'p-game2', 'p-seo'])
    expect(g[0].conversations.map((x) => x.id)).toEqual([b.id])
    // the list order (newest first) is kept inside a project
    expect(g[1].conversations.map((x) => x.id)).toEqual([c.id, a.id])
  })

  it('empty projects are listed', () => {
    const g = groupConversations(projects, [])
    expect(g).toHaveLength(3)
    expect(g.every((x) => x.conversations.length === 0)).toBe(true)
  })

  it('orphans go to the default project', () => {
    const gone = newConversation(ALL, 'claude', 'p-removed', 2)
    const blank = newConversation(ALL, 'claude', '', 3)
    const g = groupConversations(projects, [gone, blank])
    expect(g[0].conversations.map((x) => x.id)).toEqual([gone.id, blank.id])
  })

  it('finds the project a conversation runs in, or the default one', () => {
    expect(projectFor(projects, 'p-seo')?.id).toBe('p-seo')
    expect(projectFor(projects, 'p-removed')?.id).toBe('p-default')
    expect(projectFor([], 'p-seo')).toBeNull()
  })
})

describe('task projects', () => {
  it('a task whose project was removed saves the project the form shows', () => {
    // the form shows the default project for a removed id; saving keeps what is shown
    expect(taskProjectId(projects, 'p-removed')).toBe('p-default')
    expect(taskProjectId(projects, 'p-seo')).toBe('p-seo')
    expect(taskProjectId(projects, '')).toBe('p-default')
    // before the list is in, the id is kept as it is
    expect(taskProjectId(null, 'p-seo')).toBe('p-seo')
  })

  it('names a removed project as removed, not as the default one', () => {
    expect(projectLabel(projects, 'p-seo')).toEqual({ name: 'p-seo', detail: '/Users/demo/p-seo', known: true })
    expect(projectLabel([{ ...p('p-gone'), missing: true }], 'p-gone')).toEqual({ name: 'p-gone', detail: 'Folder not found', known: true })
    expect(projectLabel(projects, 'p-removed')).toEqual({ name: 'Removed project', detail: 'Edit the task to pick another project.', known: false })
  })
})

describe('removeProjectText', () => {
  it('says the folder stays and where conversations and tasks go', () => {
    const game = p('p-game2')
    expect(removeProjectText(game, 'Burrowser', 0)).toBe(
      'The folder /Users/demo/p-game2 and everything in it stay where they are. Its open conversations move to Burrowser.',
    )
    expect(removeProjectText(game, 'Burrowser', 3)).toBe(
      'The folder /Users/demo/p-game2 and everything in it stay where they are. Its open conversations move to Burrowser. Its 3 tasks will run in Burrowser from now on.',
    )
    expect(removeProjectText(game, 'Burrowser', 1)).toMatch(/ Its task will run in Burrowser from now on\.$/)
  })
})

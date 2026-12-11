import { tEn, tnEn, type T, type TN } from '../i18n/core'
import type { ProjectView } from '../bridge/types'
import type { Conversation } from './conversations'

export interface ProjectGroup {
  project: ProjectView
  conversations: Conversation[]
}

/** The project a conversation or task runs in: its own, or the default one when that is gone. */
export function projectFor(projects: ProjectView[], id: string): ProjectView | null {
  return projects.find((p) => p.id === id) ?? projects.find((p) => p.isDefault) ?? projects[0] ?? null
}

/** The project id a task form saves: the one it shows (a removed project shows, and saves, the default one). */
export function taskProjectId(projects: ProjectView[] | null, picked: string): string {
  return (projects && projectFor(projects, picked)?.id) || picked
}

/** How a task names its project; a removed one is said to be removed, not shown as the default. */
export function projectLabel(projects: ProjectView[], id: string, t: T = tEn): { name: string; detail: string; known: boolean } {
  const p = projects.find((x) => x.id === id)
  if (!p) return { name: t('projects.removed'), detail: t('projects.removedDetail'), known: false }
  return { name: p.name, detail: p.missing ? t('projects.folderNotFound') : p.path, known: true }
}

/**
 * The sidebar's projects, in the order of the project list, each with its conversations in the order
 * of `list`. Projects without conversations are listed too; a conversation whose project is gone (or
 * not known yet) shows under the default project.
 */
export function groupConversations(projects: ProjectView[], list: Conversation[]): ProjectGroup[] {
  const groups = projects.map((project) => ({ project, conversations: [] as Conversation[] }))
  const byId = new Map(groups.map((g) => [g.project.id, g]))
  const fallback = groups.find((g) => g.project.isDefault) ?? groups[0]
  for (const c of list) {
    const g = byId.get(c.projectId) ?? fallback
    g?.conversations.push(c)
  }
  return groups
}

const COLLAPSED = 'bw-projects-collapsed'

export function loadCollapsed(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(COLLAPSED) ?? '[]')
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []
  } catch {
    return []
  }
}

export function saveCollapsed(ids: string[]) {
  try {
    localStorage.setItem(COLLAPSED, JSON.stringify(ids))
  } catch {
    // storage unavailable: the rows stay as they are in this window only
  }
}

/** What the remove dialog says happens: the folder stays, conversations and tasks go to the default project. */
export function removeProjectText(project: ProjectView, defaultName: string, taskCount: number, t: T = tEn, tn: TN = tnEn): string {
  const vars = { path: project.path, default: defaultName }
  return taskCount === 0 ? t('projects.remove.text', vars) : tn('projects.remove.withTasks', taskCount, vars)
}

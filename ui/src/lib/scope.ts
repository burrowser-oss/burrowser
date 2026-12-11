import { tEn, tnEn, type T, type TN } from '../i18n/core'
import type { AgentId, ChatScope, IdentityView } from '../bridge/types'

/** Every new conversation starts here; limiting it is the exception. */
export const ALL: ChatScope = { kind: 'all' }

const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()

/** Every group in use, once each (case-insensitive, first spelling wins), sorted by name. */
export function allGroups(ids: IdentityView[] | null | undefined): string[] {
  const out: string[] = []
  for (const g of (ids ?? []).flatMap((i) => i.groups ?? [])) if (!out.some((o) => same(o, g))) out.push(g)
  return out.sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()))
}

/** The identities in a group. */
export function inGroup(ids: IdentityView[] | null | undefined, group: string): IdentityView[] {
  return (ids ?? []).filter((i) => (i.groups ?? []).some((g) => same(g, group)))
}

/** The identities the scope covers now, in list order. The shell resolves it again when each run starts. */
export function resolveScope(scope: ChatScope, ids: IdentityView[] | null | undefined): IdentityView[] {
  const list = ids ?? []
  switch (scope.kind) {
    case 'all':
      return list
    case 'group':
      return inGroup(list, scope.name)
    case 'identities':
      return list.filter((i) => scope.ids.includes(i.id))
  }
}

/** The compact header label: "All profiles", "Group: Work", "Shop", "3 profiles". */
export function scopeLabel(scope: ChatScope, ids: IdentityView[] | null | undefined, t: T = tEn, tn: TN = tnEn): string {
  if (scope.kind === 'all') return t('scope.all')
  if (scope.kind === 'group') return t('scope.group', { name: scope.name })
  const picked = resolveScope(scope, ids)
  if (picked.length === 0) return t('scope.none')
  if (picked.length === 1) return picked[0].name
  return tn('scope.profiles', picked.length)
}

/** Why a message cannot be sent with this scope (the shell says the same), or null. */
export function scopeProblem(scope: ChatScope, ids: IdentityView[] | null | undefined, t: T = tEn): string | null {
  if (resolveScope(scope, ids).length > 0) return null
  if (scope.kind === 'all') return t('scope.problem.none')
  if (scope.kind === 'group') return t('scope.problem.groupGone', { name: scope.name })
  if (scope.ids.length === 0) return t('scope.problem.pickOne')
  return t('scope.problem.pickedGone')
}

/**
 * Checks or unchecks one identity. From All or a group the limit starts with just that one;
 * unchecking the last one goes back to All.
 */
export function toggleIdentity(scope: ChatScope, id: string): ChatScope {
  if (scope.kind !== 'identities') return { kind: 'identities', ids: [id] }
  const ids = scope.ids.includes(id) ? scope.ids.filter((x) => x !== id) : [...scope.ids, id]
  return ids.length ? { kind: 'identities', ids } : ALL
}

/** Whether the identity is checked in the picker (only when the person picked identities one by one). */
export function isPicked(scope: ChatScope, id: string): boolean {
  return scope.kind === 'identities' && scope.ids.includes(id)
}

/** The one identity the conversation can use, when the scope covers exactly one. */
export function onlyIdentity(scope: ChatScope, ids: IdentityView[] | null | undefined): IdentityView | null {
  const picked = resolveScope(scope, ids)
  return picked.length === 1 ? picked[0] : null
}

/** Agents that can read files on this computer in a chat (Burrowser's token file included), so a limit cannot hold them. */
const READS_FILES: AgentId[] = ['codex', 'hermes']

/** One line shown with a limited conversation when the agent could step around the limit; null otherwise. */
export function limitNote(scope: ChatScope, agentId: AgentId, agentName: string, t: T = tEn): string | null {
  if (scope.kind === 'all' || !READS_FILES.includes(agentId)) return null
  return t('scope.limitNote', { agent: agentName })
}

import type { IdentityView } from '../bridge/types'

/** How many rows a long list shows before it asks for more (or for a search). */
export const PAGE = 100

/** A profile matches when every word of the query is in its name or one of its groups. */
export function matchesProfile(i: IdentityView, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean)
  if (words.length === 0) return true
  const hay = [i.name, ...(i.groups ?? [])].join(' ').toLowerCase()
  return words.every((w) => hay.includes(w))
}

/** Profiles that need you or are in use first, then the most recently used, then the newest. */
export function byRecent(list: IdentityView[]): IdentityView[] {
  const rank = (i: IdentityView) => (i.status === 'needs' ? 0 : i.status === 'working' || i.running ? 1 : 2)
  return list
    .map((i, at) => ({ i, at }))
    .sort((a, b) => rank(a.i) - rank(b.i) || (b.i.lastUsedAt ?? 0) - (a.i.lastUsedAt ?? 0) || b.i.createdAt - a.i.createdAt || a.at - b.at)
    .map((x) => x.i)
}

/** The profiles a picker lists: the picked ones first, then the rest by recent use, up to `max`. */
export function pickerProfiles(list: IdentityView[], query: string, picked: (id: string) => boolean, max = 50): { shown: IdentityView[]; hidden: number } {
  const hits = byRecent(list.filter((i) => matchesProfile(i, query)))
  const ordered = [...hits.filter((i) => picked(i.id)), ...hits.filter((i) => !picked(i.id))]
  return { shown: ordered.slice(0, max), hidden: Math.max(0, ordered.length - max) }
}

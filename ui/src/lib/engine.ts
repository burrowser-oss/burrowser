import type { KernelCatalog, KernelDownload, KernelEvent, KernelInstalled } from '../bridge/types'
import { tEn, type Lang, type T } from '../i18n/core'
import { relativeTime } from '../i18n/format'
import { formatBytes } from './browsers'

/** The download state after a bw://kernel event. */
export function applyKernelEvent(ev: KernelEvent): KernelDownload | null {
  return ev.kind === 'done' ? null : ev.download
}

/** 0 to 100, or null while the size is not known. */
export function percent(d: KernelDownload): number | null {
  if (!d.total || d.total <= 0) return null
  return Math.floor((Math.min(d.received, d.total) * 100) / d.total)
}

/** "312 MB of 540 MB", or what arrived so far when the size is not known yet. */
export function progressText(d: KernelDownload, t: T = tEn): string {
  if (d.received === 0 && !d.total) return t('engine.progress.starting')
  const got = formatBytes(d.received, t)
  return d.total ? t('engine.progress.of', { got, total: formatBytes(d.total, t) }) : t('engine.progress.soFar', { got })
}

export function downloadTitle(d: KernelDownload, t: T = tEn): string {
  if (d.error) return d.first ? t('engine.download.failedFirst') : t('engine.download.failedUpdate')
  if (d.first) return t('engine.download.first')
  return d.version ? t('engine.download.version', { version: d.version }) : t('engine.download.update')
}

/** Why opening a browser waits: only while the first engine downloads. */
export function openWait(d: KernelDownload | null | undefined, t: T = tEn): string | null {
  if (!d || !d.first || d.error) return null
  const p = percent(d)
  return p === null ? t('engine.openWait') : t('engine.openWait.percent', { percent: p })
}

/** Notices without the "still downloading" ones once browsers can open; the same list when nothing changes. */
export function withoutStaleWait<N extends { about?: 'engine' }>(list: N[], d: KernelDownload | null | undefined): N[] {
  return openWait(d) === null && list.some((n) => n.about === 'engine') ? list.filter((n) => n.about !== 'engine') : list
}

export function lastChecked(at: number | null | undefined, now: number = Date.now(), t: T = tEn, lang: Lang = 'en'): string {
  return at ? t('engine.lastChecked', { when: relativeTime(at, lang, { now, t }) }) : t('engine.notChecked')
}

export interface EngineRow {
  id: string
  version: string
  /** "Chrome 158, 512 MB" */
  detail: string
  pills: { cls: string; text: string }[]
  /** Why it can't be removed now; null when it can. */
  keep: string | null
  /** Shown under the row. */
  note: string | null
}

export function engineRow(k: KernelInstalled, t: T = tEn): EngineRow {
  const pills: EngineRow['pills'] = []
  if (k.active || k.inUse) pills.push({ cls: 'bw-pill bw-pill--done', text: t('engine.pill.inUse') })
  if (k.pending && !k.active) pills.push({ cls: 'bw-pill bw-pill--working', text: t('engine.pill.next') })
  if (k.pinned) pills.push({ cls: 'bw-pill bw-pill--idle', text: t('engine.pill.pinned') })
  const keep = k.active
    ? t('engine.keep.active')
    : k.inUse
      ? t('engine.keep.inUse')
      : null
  const note = k.pending && !k.active
    ? t('engine.note.next')
    : k.previous
      ? t('engine.note.previous')
      : null
  const detail = k.sizeBytes ? t('engine.detail', { label: k.label, size: formatBytes(k.sizeBytes, t) }) : k.label
  return { id: k.id, version: k.version, detail, pills, keep, note }
}

/** The line under an installed version: its detail, then the note and the reason it is kept, if any. */
export function engineRowHint(r: Pick<EngineRow, 'detail' | 'note' | 'keep'>, t: T = tEn): string {
  const { detail, note, keep } = r
  if (note && keep) return t('engine.row.detailNoteKeep', { detail, note, keep })
  if (note) return t('engine.row.detailNote', { detail, note })
  if (keep) return t('engine.row.detailKeep', { detail, keep })
  return detail
}

/** The installed version browsers use now. */
export function activeOf(c: KernelCatalog): KernelInstalled | null {
  return c.installed.find((k) => k.active) ?? null
}

/** What "Check for updates" found, for its toast. */
export function checkResult(before: KernelCatalog, after: KernelCatalog, t: T = tEn): { title: string; body?: string } {
  const pending = after.installed.find((k) => k.pending && !k.active)
  const fresh = pending && !before.installed.some((k) => k.id === pending.id)
  if (fresh) return { title: t('engine.check.ready', { version: pending.version }), body: t('engine.note.next') }
  if (after.active && after.active !== before.active) {
    const k = after.installed.find((x) => x.id === after.active)
    return { title: t('engine.check.now', { version: k?.version ?? after.active }) }
  }
  if (!after.autoUpdate && after.available[0] && !after.available[0].installed) {
    return { title: t('engine.check.available', { version: after.available[0].version }), body: t('engine.check.availableBody') }
  }
  return { title: t('engine.check.upToDate') }
}

/** The hint under "Update the engine automatically", true to what the next check does. */
export function autoUpdateHint(c: Pick<KernelCatalog, 'autoUpdate' | 'pinned'>, t: T = tEn): string {
  if (c.pinned && c.autoUpdate) return t('engine.hint.pinnedAuto')
  if (c.pinned) return t('engine.hint.pinned')
  if (c.autoUpdate) return t('engine.hint.auto')
  return t('engine.hint.manual')
}

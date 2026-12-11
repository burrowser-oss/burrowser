import type { AppUpdateStatus, AppUpdateView } from '../bridge/types'
import { tEn, type Lang, type T } from '../i18n/core'
import { lastChecked } from './engine'

/** What the main button does: install and restart, download, or open the download page. */
export type UpdateAction = 'restart' | 'download' | 'page'

/** 0 to 100, or null while the size is not known. */
export function pct(s: Extract<AppUpdateStatus, { state: 'downloading' }>): number | null {
  if (!s.total || s.total <= 0) return null
  return Math.floor((Math.min(s.received, s.total) * 100) / s.total)
}

export function updateLine(v: AppUpdateView, t: T = tEn): string {
  const s = v.status
  switch (s.state) {
    case 'off':
      return t('updates.line.off')
    case 'idle':
      return t('updates.line.idle')
    case 'checking':
      return t('updates.line.checking')
    case 'upToDate':
      return t('updates.line.upToDate')
    case 'available':
      return t('updates.line.available', { version: s.version })
    case 'downloading': {
      const p = pct(s)
      return p === null ? t('updates.line.downloading', { version: s.version }) : t('updates.line.downloadingPercent', { version: s.version, percent: p })
    }
    case 'ready':
      return t('updates.line.ready', { version: s.version })
    case 'failed':
      return s.version ? t('updates.line.downloadFailed') : t('updates.line.checkFailed')
  }
}

export function updatePill(v: AppUpdateView, t: T = tEn): { cls: string; text: string } | null {
  switch (v.status.state) {
    case 'upToDate':
      return { cls: 'bw-pill bw-pill--done', text: t('updates.pill.upToDate') }
    case 'available':
      return { cls: 'bw-pill bw-pill--idle', text: t('updates.pill.available') }
    case 'downloading':
      return { cls: 'bw-pill bw-pill--working', text: t('updates.pill.downloading') }
    case 'ready':
      return { cls: 'bw-pill bw-pill--done', text: t('updates.pill.ready') }
    case 'failed':
      return { cls: 'bw-pill bw-pill--warning', text: t('updates.pill.failed') }
    default:
      return null
  }
}

export function updateHint(v: AppUpdateView, now: number = Date.now(), t: T = tEn, lang: Lang = 'en'): string {
  const s = v.status
  switch (s.state) {
    case 'off':
      return t('updates.hint.off')
    case 'idle':
    case 'upToDate':
      return lastChecked(v.lastCheckedAt, now, t, lang)
    case 'checking':
      return ' '
    case 'available': {
      const manual = v.installKind === 'manual'
      // the release notes come from the server as they are; they lead the hint as one sentence
      if (s.notes) {
        const notes = s.notes.trim().replace(/\.?$/, '.')
        return manual ? t('updates.hint.manualNotes', { notes }) : t('updates.hint.availableNotes', { notes })
      }
      return manual ? t('updates.hint.manual') : t('updates.hint.available')
    }
    case 'downloading':
      return t('updates.hint.downloading')
    case 'ready':
      return t('updates.hint.ready')
    case 'failed':
      return s.error
  }
}

export function updateAction(v: AppUpdateView): UpdateAction | null {
  const s = v.status
  if (s.state === 'ready') return 'restart'
  if (v.installKind === 'manual') return s.state === 'available' ? 'page' : null
  if (s.state === 'available' || (s.state === 'failed' && s.version)) return 'download'
  return null
}

export function actionLabel(a: UpdateAction, t: T = tEn): string {
  return a === 'restart' ? t('updates.action.restart') : a === 'download' ? t('updates.action.download') : t('updates.action.page')
}

export interface RequiredBanner {
  title: string
  body: string
  /** null while a download runs or before a check found the version. */
  action: UpdateAction | null
}

/** The banner while this version is below the server's minimum; null once put off for this session. */
export function requiredBanner(v: AppUpdateView | null, dismissed: boolean, t: T = tEn): RequiredBanner | null {
  if (!v?.required || dismissed) return null
  const r = v.required
  return {
    title: t('updates.required.title'),
    body: t('updates.required.body', { current: v.currentVersion, min: r.minSupported, latest: r.latest }),
    action: v.installKind === 'manual' ? 'page' : updateAction(v),
  }
}

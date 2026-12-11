import type { ImportReport } from '../bridge'
import type { T, TN } from '../i18n/core'

export interface ImportToast {
  tone: 'success' | 'warning' | 'error'
  title: string
  body?: string
}

/** The toast that tells the user how a profile import went. */
export function importToast(r: ImportReport, t: T, tn: TN): ImportToast {
  const body = r.failed.length ? r.failed.map((f) => t('profiles.import.failedLine', { file: f.file, message: f.message })).join('\n') : undefined
  if (r.imported.length === 0) return { tone: 'error', title: t('profiles.import.failed'), body }
  if (r.failed.length === 0) return { tone: 'success', title: tn('profiles.import.done', r.imported.length) }
  return { tone: 'warning', title: t('profiles.import.partial', { done: r.imported.length, failed: r.failed.length }), body }
}

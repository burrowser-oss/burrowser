// Dates, numbers and relative times in the UI language.
import { tEn, type Lang, type T } from './core'

export function formatDate(ms: number, lang: Lang, opts?: Intl.DateTimeFormatOptions): string {
  return new Intl.DateTimeFormat(lang, opts).format(ms)
}

export function formatNumber(n: number, lang: Lang): string {
  return new Intl.NumberFormat(lang).format(n)
}

/**
 * "3 minutes ago" in lang; the date itself after 30 days. `t` gives the words Intl has none for
 * (time.never, time.justNow) and defaults to English.
 */
export function relativeTime(at: number | null | undefined, lang: Lang, opts: { now?: number; t?: T } = {}): string {
  const { now = Date.now(), t = tEn } = opts
  if (!at) return t('time.never')
  const s = Math.max(0, Math.round((now - at) / 1000))
  if (s < 60) return t('time.justNow')
  const rtf = new Intl.RelativeTimeFormat(lang, { numeric: 'always' })
  const min = Math.round(s / 60)
  if (min < 60) return rtf.format(-min, 'minute')
  const h = Math.round(min / 60)
  if (h < 24) return rtf.format(-h, 'hour')
  const d = Math.round(h / 24)
  if (d < 30) return rtf.format(-d, 'day')
  return formatDate(at, lang, { month: 'short', day: 'numeric' })
}

/** "A, B, C" in lang (a plain list of names, no "and" in English). */
export function formatList(items: string[], lang: Lang): string {
  return new Intl.ListFormat(lang, { type: 'conjunction', style: 'narrow' }).format(items)
}

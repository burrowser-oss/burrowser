import { relativeTime as relativeIn } from '../i18n/format'

/** English; screens use relativeTime from i18n/format with the UI language. */
export function relativeTime(at: number | null | undefined, now: number = Date.now()): string {
  return relativeIn(at, 'en', { now })
}

export function clock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000))
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`
}

export function seconds(ms: number): string {
  return ms < 10_000 ? `${(ms / 1000).toFixed(1)}s` : `${Math.round(ms / 1000)}s`
}

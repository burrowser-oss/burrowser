import type { Schedule } from '../bridge/types'
import { tEn, tnEn, type T, type TN } from '../i18n/core'

export type ScheduleMode = 'manual' | 'daily' | 'days' | 'every'

/** What the schedule picker edits. Every field is kept while the mode changes, so switching back loses nothing. */
export interface ScheduleForm {
  mode: ScheduleMode
  /** 1-7, Monday = 1 (used by 'days'). */
  days?: number[]
  /** "HH:MM", 24-hour (used by 'daily' and 'days'). */
  at?: string
  /** Used by 'every'. */
  hours?: number
}

/** The intervals the shell accepts. */
export const EVERY_HOURS = [1, 2, 3, 4, 6, 8, 12]

export const DEFAULT_AT = '09:00'

/** Keys of the picker's mode names. */
export const MODE_KEY: Record<ScheduleMode, string> = {
  manual: 'schedule.mode.manual',
  daily: 'schedule.mode.daily',
  days: 'schedule.mode.days',
  every: 'schedule.mode.every',
}

/** Keys of the short day names, Monday first. */
export const DAY_KEY = ['schedule.day.mon', 'schedule.day.tue', 'schedule.day.wed', 'schedule.day.thu', 'schedule.day.fri', 'schedule.day.sat', 'schedule.day.sun']

export type ScheduleResult = { schedule: Schedule } | { error: string }

const TIME = /^([01]\d|2[0-3]):[0-5]\d$/

/** Turns the picker's state into the wire format, or says what is missing. */
export function toSchedule(f: ScheduleForm, t: T = tEn): ScheduleResult {
  const at = f.at ?? DEFAULT_AT
  switch (f.mode) {
    case 'manual':
      return { schedule: { kind: 'manual' } }
    case 'daily':
      if (!TIME.test(at)) return { error: t('schedule.error.time') }
      return { schedule: { kind: 'daily', at } }
    case 'days': {
      const days = [...new Set(f.days ?? [])].filter((d) => Number.isInteger(d) && d >= 1 && d <= 7).sort((a, b) => a - b)
      if (days.length === 0) return { error: t('schedule.error.day') }
      if (!TIME.test(at)) return { error: t('schedule.error.time') }
      return { schedule: { kind: 'weekly', days, at } }
    }
    case 'every': {
      const hours = f.hours ?? 0
      if (!EVERY_HOURS.includes(hours)) return { error: t('schedule.error.every') }
      return { schedule: { kind: 'everyHours', hours } }
    }
  }
}

/** The picker's state for a stored schedule. Unused fields get defaults. */
export function fromSchedule(s: Schedule): Required<ScheduleForm> {
  switch (s.kind) {
    case 'manual':
      return { mode: 'manual', days: [], at: DEFAULT_AT, hours: 4 }
    case 'daily':
      return { mode: 'daily', days: [], at: s.at, hours: 4 }
    case 'weekly':
      return { mode: 'days', days: s.days, at: s.at, hours: 4 }
    case 'everyHours':
      return { mode: 'every', days: [], at: DEFAULT_AT, hours: s.hours }
  }
}

export function everyLabel(hours: number, tn: TN = tnEn): string {
  return tn('schedule.everyHours', hours)
}

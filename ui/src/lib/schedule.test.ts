import { describe, expect, it } from 'vitest'
import type { Schedule } from '../bridge/types'
import { EVERY_HOURS, fromSchedule, toSchedule, type ScheduleForm } from './schedule'

describe('toSchedule', () => {
  it('asks for at least one day', () => {
    expect(toSchedule({ mode: 'days', days: [], at: '09:00' })).toEqual({ error: 'Pick at least one day.' })
  })

  it('sorts and dedupes the days', () => {
    expect(toSchedule({ mode: 'days', days: [5, 1, 1, 3], at: '08:30' })).toEqual({ schedule: { kind: 'weekly', days: [1, 3, 5], at: '08:30' } })
  })

  it('only accepts the supported intervals', () => {
    for (const h of EVERY_HOURS) expect(toSchedule({ mode: 'every', hours: h })).toEqual({ schedule: { kind: 'everyHours', hours: h } })
    for (const h of [0, 5, 7, 24, 1.5]) expect('error' in toSchedule({ mode: 'every', hours: h })).toBe(true)
  })

  it('rejects a bad time', () => {
    expect('error' in toSchedule({ mode: 'daily', at: '25:00' })).toBe(true)
    expect('error' in toSchedule({ mode: 'daily', at: '' })).toBe(true)
  })

  it('manual needs nothing', () => {
    expect(toSchedule({ mode: 'manual' })).toEqual({ schedule: { kind: 'manual' } })
  })
})

describe('fromSchedule', () => {
  const all: Schedule[] = [{ kind: 'manual' }, { kind: 'daily', at: '07:15' }, { kind: 'weekly', days: [2, 4], at: '18:00' }, { kind: 'everyHours', hours: 6 }]

  it('round-trips a schedule', () => {
    for (const s of all) expect(toSchedule(fromSchedule(s))).toEqual({ schedule: s })
  })

  it('round-trips a form', () => {
    const forms: ScheduleForm[] = [
      { mode: 'manual', days: [], at: '09:00', hours: 4 },
      { mode: 'daily', days: [], at: '07:15', hours: 4 },
      { mode: 'days', days: [1, 5], at: '08:30', hours: 4 },
      { mode: 'every', days: [], at: '09:00', hours: 12 },
    ]
    for (const f of forms) {
      const r = toSchedule(f)
      expect('schedule' in r && fromSchedule(r.schedule)).toEqual(f)
    }
  })
})

describe('schedule words', () => {
  it('has every key in English and counts hours', async () => {
    const { en } = await import('../i18n/core')
    const { DAY_KEY, MODE_KEY, everyLabel } = await import('./schedule')
    for (const k of [...DAY_KEY, ...Object.values(MODE_KEY)]) expect(en[k]).toBeTruthy()
    expect(everyLabel(1)).toBe('Every hour')
    expect(everyLabel(6)).toBe('Every 6 hours')
    expect(toSchedule({ mode: 'daily', at: '' }, (k) => `[${k}]`)).toEqual({ error: '[schedule.error.time]' })
  })
})

import { describe, expect, it } from 'vitest'
import type { CloudProfile } from '../bridge'
import { tEn } from '../i18n/core'
import { exportFileName, notHere, syncLine } from './sync'

const NOW = Date.UTC(2026, 11, 28, 12)
const line = (s: Parameters<typeof syncLine>[0], running = false) => syncLine(s, running, 'en', tEn, NOW)

describe('syncLine', () => {
  it('says what an unsynced profile would upload, or why it cannot be turned on now', () => {
    expect(line({ state: 'off' })).toContain('proxy password')
    expect(line({ state: 'off' }, true)).toBe('Close the browser to turn on sync.')
  })

  it('says when a pending profile goes up', () => {
    expect(line({ state: 'pending', syncedAt: 1 })).toBe('Changes on this computer are not uploaded yet.')
    expect(line({ state: 'pending', syncedAt: 1 }, true)).toBe('Uploads when its browser closes.')
  })

  it('says when it last synced', () => {
    expect(line({ state: 'synced', syncedAt: NOW - 5 * 60_000 })).toMatch(/^Synced 5 min/)
    expect(line({ state: 'syncing' })).toBe('Syncing')
  })
})

describe('notHere', () => {
  it('keeps the profiles this computer does not have', () => {
    const p = (syncId: string, localId: string | null): CloudProfile => ({ syncId, name: syncId, localId })
    expect(notHere([p('a', 'work'), p('b', null)]).map((x) => x.syncId)).toEqual(['b'])
  })
})

describe('exportFileName', () => {
  it('is the name without what file systems refuse', () => {
    expect(exportFileName('Work')).toBe('Work.fpprofile')
    expect(exportFileName('A/B: "shop"?')).toBe('A B shop.fpprofile')
    expect(exportFileName('..')).toBe('profile.fpprofile')
  })
})

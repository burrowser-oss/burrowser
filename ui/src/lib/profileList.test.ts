import { describe, expect, it } from 'vitest'
import type { IdentityView } from '../bridge/types'
import { byRecent, matchesProfile, pickerProfiles } from './profileList'

const p = (x: Partial<IdentityView>): IdentityView => ({ id: 'x', name: 'X', createdAt: 0, tone: 0, status: 'idle', ...x })

describe('profile lists', () => {
  it('matches every word against the name and groups', () => {
    const i = p({ name: 'Shop US 12', groups: ['Amazon'] })
    expect(matchesProfile(i, 'shop amaz')).toBe(true)
    expect(matchesProfile(i, 'shop ebay')).toBe(false)
    expect(matchesProfile(i, '  ')).toBe(true)
  })

  it('puts profiles that need you or are in use first, then the recently used', () => {
    const l = [p({ id: 'old', lastUsedAt: 1 }), p({ id: 'new', lastUsedAt: 9 }), p({ id: 'busy', status: 'working' }), p({ id: 'needs', status: 'needs' })]
    expect(byRecent(l).map((i) => i.id)).toEqual(['needs', 'busy', 'new', 'old'])
  })

  it('lists picked profiles first and caps the rest', () => {
    const l = Array.from({ length: 80 }, (_, n) => p({ id: `p${n}`, name: `P${n}`, lastUsedAt: n }))
    const r = pickerProfiles(l, '', (id) => id === 'p0', 10)
    expect(r.shown[0].id).toBe('p0')
    expect(r.shown).toHaveLength(10)
    expect(r.hidden).toBe(70)
  })
})

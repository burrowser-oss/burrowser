import { describe, expect, it } from 'vitest'
import type { IdentityView, ImportReport } from '../bridge'
import { tEn, tnEn } from '../i18n/core'
import { importToast } from './importProfiles'

const view = (name: string): IdentityView => ({ id: name, name, groups: [], createdAt: 0, tone: 0, status: 'idle' })
const report = (imported: string[], failed: { file: string; message: string }[]): ImportReport => ({
  imported: imported.map(view),
  failed,
  identities: imported.map(view),
})

describe('importToast', () => {
  it('is a success with the count when everything imported', () => {
    const r = importToast(report(['a', 'b'], []), tEn, tnEn)
    expect(r.tone).toBe('success')
    expect(r.title).toContain('2')
    expect(r.body).toBeUndefined()
  })

  it('is a warning listing the failed file when only some imported', () => {
    const r = importToast(report(['a'], [{ file: 'bad.zip', message: 'not a profile file' }]), tEn, tnEn)
    expect(r.tone).toBe('warning')
    expect(r.title).toContain('1')
    expect(r.body).toContain('bad.zip')
    expect(r.body).toContain('not a profile file')
  })

  it('is an error when nothing imported', () => {
    const r = importToast(report([], [{ file: 'bad.zip', message: 'broken' }]), tEn, tnEn)
    expect(r.tone).toBe('error')
    expect(r.body).toContain('bad.zip')
  })
})

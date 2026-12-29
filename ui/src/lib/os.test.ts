import { describe, expect, it } from 'vitest'
import { isMac, osKey } from './os'

const MAC = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15'
const WINDOWS = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/159.0.0.0'
const LINUX = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15'

describe('osKey', () => {
  it('uses the words of the system the app runs on', () => {
    expect([MAC, WINDOWS, LINUX].map(isMac)).toEqual([true, false, false])
    expect(osKey('projects.showInFinder', MAC)).toBe('projects.showInFinder')
    expect(osKey('projects.showInFinder', WINDOWS)).toBe('projects.showInFolder')
    expect(osKey('onboarding.ready.lead', WINDOWS)).toBe('onboarding.ready.lead.tray')
    expect(osKey('settings.autostart.hint', LINUX)).toBe('settings.autostart.hint.tray')
  })
})

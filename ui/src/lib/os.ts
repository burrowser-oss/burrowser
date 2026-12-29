/** Texts that name a part of macOS, and what they are called on Windows and Linux. */
const ELSEWHERE = {
  'projects.showInFinder': 'projects.showInFolder',
  'settings.autostart.hint': 'settings.autostart.hint.tray',
  'onboarding.ready.lead': 'onboarding.ready.lead.tray',
} as const

const agent = () => (typeof navigator === 'undefined' ? 'Macintosh' : navigator.userAgent)

export function isMac(userAgent = agent()): boolean {
  return /Macintosh/.test(userAgent)
}

export function osKey<K extends keyof typeof ELSEWHERE>(key: K, userAgent = agent()) {
  return isMac(userAgent) ? key : ELSEWHERE[key]
}

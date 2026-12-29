import type { CloudProfile, SyncStatus } from '../bridge'
import type { Lang, T } from '../i18n/core'
import { relativeTime } from '../i18n/format'

/** One line under the switch. A conflict has its own panel. */
export function syncLine(s: SyncStatus, running: boolean, lang: Lang, t: T, now = Date.now()): string {
  switch (s.state) {
    case 'off':
      return running ? t('profile.sync.closeFirst') : t('profile.sync.hint')
    case 'syncing':
      return t('profile.sync.syncing')
    case 'synced':
      return s.syncedAt ? t('profile.sync.synced', { when: relativeTime(s.syncedAt, lang, { t, now }) }) : ''
    case 'conflict':
      return t('profiles.meta.conflict')
    case 'pending':
      return running ? t('profile.sync.pendingOpen') : t('profile.sync.pending')
  }
}

export const notHere = (l: CloudProfile[]): CloudProfile[] => l.filter((p) => !p.localId)

/** A file name every system accepts. */
export function exportFileName(name: string): string {
  const safe = name
    // eslint-disable-next-line no-control-regex
    .replace(/[\\/:*?"<>|\u0000-\u001f]+/g, ' ')
    .replace(/\s+/g, ' ')
    .replace(/^[. ]+|[. ]+$/g, '')
  return `${safe || 'profile'}.fpprofile`
}

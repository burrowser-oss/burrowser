import { afterEach, describe, expect, it, vi } from 'vitest'
import type { AppUpdateStatus, AppUpdateView, CmdError } from '../bridge/types'
import { actionLabel, requiredBanner, updateAction, updateHint, updateLine, updatePill } from './appUpdate'

async function mockFor(scenario: string) {
  vi.stubGlobal('location', { search: `?scenario=${scenario}&fast` })
  const { mockApi } = await import('../bridge/mock')
  return mockApi()
}

afterEach(() => {
  vi.unstubAllGlobals()
})

const NOW = 1_800_000_000_000

function view(status: AppUpdateStatus, patch: Partial<AppUpdateView> = {}): AppUpdateView {
  return {
    currentVersion: '0.1.0',
    status,
    installKind: 'self',
    autoDownload: true,
    lastCheckedAt: NOW - 2 * 3_600_000,
    downloadUrl: 'https://burrowser.com/mac',
    required: null,
    ...patch,
  }
}

describe('app update wording', () => {
  it('says where the update is', () => {
    expect(updateLine(view({ state: 'off' }))).toBe('Updates are turned off in this build.')
    expect(updateLine(view({ state: 'upToDate' }))).toBe('Burrowser is up to date')
    expect(updateLine(view({ state: 'checking' }))).toBe('Checking for updates')
    expect(updateLine(view({ state: 'available', version: '0.2.0', notes: null }))).toBe('Version 0.2.0 is available')
    expect(updateLine(view({ state: 'downloading', version: '0.2.0', received: 21, total: 50 }))).toBe('Downloading version 0.2.0: 42%')
    expect(updateLine(view({ state: 'downloading', version: '0.2.0', received: 0, total: null }))).toBe('Downloading version 0.2.0')
    expect(updateLine(view({ state: 'ready', version: '0.2.0' }))).toBe('Version 0.2.0 is ready to install')
    expect(updateLine(view({ state: 'failed', error: 'x', version: '0.2.0' }))).toBe("The update didn't download")
    expect(updateLine(view({ state: 'failed', error: 'x', version: null }))).toBe("Couldn't check for updates")
  })

  it('hints say what happens next', () => {
    expect(updateHint(view({ state: 'upToDate' }), NOW)).toBe('Last checked 2 hours ago')
    expect(updateHint(view({ state: 'idle' }, { lastCheckedAt: null }), NOW)).toBe('Not checked yet')
    expect(updateHint(view({ state: 'ready', version: '0.2.0' }), NOW)).toBe(
      'Restart to update now, or Burrowser installs it the next time you quit. Nothing restarts until you say so.',
    )
    expect(updateHint(view({ state: 'available', version: '0.2.0', notes: null }, { installKind: 'manual' }), NOW)).toBe(
      "This copy of Burrowser was installed with a package it can't replace by itself. Download the new version and install it the same way.",
    )
    expect(updateHint(view({ state: 'available', version: '0.2.0', notes: 'Faster sign-in.' }, { autoDownload: false }), NOW)).toBe(
      'Faster sign-in. Automatic updates are off. Download it now, then restart Burrowser to install it.',
    )
    expect(updateHint(view({ state: 'failed', error: 'Burrowser couldn\'t reach the update server.', version: null }), NOW)).toBe(
      "Burrowser couldn't reach the update server.",
    )
    expect(updateHint(view({ state: 'off' }), NOW)).toContain('burrowser.com/download')
  })

  it('passes the language to the last-checked time', () => {
    const tr = (key: string, vars?: Record<string, string | number>) => `[${key}${vars ? ` ${Object.values(vars).join('|')}` : ''}]`
    expect(updateHint(view({ state: 'upToDate' }), NOW, tr, 'de')).toBe('[engine.lastChecked vor 2 Stunden]')
    expect(updateLine(view({ state: 'downloading', version: '0.2.0', received: 21, total: 50 }), tr)).toBe('[updates.line.downloadingPercent 0.2.0|42]')
  })

  it('offers the one action that fits', () => {
    expect(updateAction(view({ state: 'ready', version: '0.2.0' }))).toBe('restart')
    expect(updateAction(view({ state: 'available', version: '0.2.0', notes: null }))).toBe('download')
    expect(updateAction(view({ state: 'failed', error: 'x', version: '0.2.0' }))).toBe('download')
    expect(updateAction(view({ state: 'available', version: '0.2.0', notes: null }, { installKind: 'manual' }))).toBe('page')
    expect(updateAction(view({ state: 'upToDate' }))).toBeNull()
    expect(updateAction(view({ state: 'failed', error: 'x', version: null }))).toBeNull()
    expect(updateAction(view({ state: 'off' }))).toBeNull()
    expect(actionLabel('restart')).toBe('Restart to update')
    expect(actionLabel('download')).toBe('Download update')
    expect(actionLabel('page')).toBe('Download the new version')
  })

  it('pills', () => {
    expect(updatePill(view({ state: 'ready', version: '0.2.0' }))?.text).toBe('Ready')
    expect(updatePill(view({ state: 'downloading', version: '0.2.0', received: 1, total: 2 }))?.text).toBe('Downloading')
    expect(updatePill(view({ state: 'upToDate' }))?.text).toBe('Up to date')
    expect(updatePill(view({ state: 'off' }))).toBeNull()
  })

  it('the minimum version banner presses the update and can be put off for the session', () => {
    const required = { minSupported: '0.2.0', latest: '0.3.0' }
    expect(requiredBanner(view({ state: 'upToDate' }), false)).toBeNull()
    const b = requiredBanner(view({ state: 'available', version: '0.3.0', notes: null }, { required, autoDownload: false }), false)
    expect(b?.title).toBe('This version of Burrowser is no longer supported')
    expect(b?.body).toBe('Burrowser 0.1.0 is older than 0.2.0, the oldest version the server still supports. Update to version 0.3.0. Your profiles stay as they are.')
    expect(b?.action).toBe('download')
    expect(requiredBanner(view({ state: 'ready', version: '0.3.0' }, { required }), false)?.action).toBe('restart')
    expect(requiredBanner(view({ state: 'available', version: '0.3.0', notes: null }, { required, installKind: 'manual' }), false)?.action).toBe('page')
    // even before a check found it, a manual install gets the page
    expect(requiredBanner(view({ state: 'idle' }, { required, installKind: 'manual' }), false)?.action).toBe('page')
    expect(requiredBanner(view({ state: 'ready', version: '0.3.0' }, { required }), true)).toBeNull()
    for (const t of [b!.title, b!.body]) expect(t).not.toMatch(/[\u2013\u2014!]/)
  })
})

describe('app update (mock bridge)', () => {
  it('up to date by default; a check finds nothing', async () => {
    const api = await mockFor('settings')
    expect((await api.appUpdateState()).status).toEqual({ state: 'upToDate' })
    expect((await api.appUpdateCheck()).status).toEqual({ state: 'upToDate' })
  })

  it('downloads with progress, then asks before restarting over open browsers', async () => {
    const api = await mockFor('settings-update-downloading')
    const seen: AppUpdateStatus['state'][] = []
    api.on('bw://app-update', (v) => seen.push(v.status.state))
    const start = await api.appUpdateState()
    expect(start.status.state).toBe('downloading')
    await new Promise((r) => setTimeout(r, 200))
    expect(seen).toContain('downloading')
    expect((await api.appUpdateState()).status).toEqual({ state: 'ready', version: '0.2.0' })
    // a browser is open in this scenario: ask first
    const err = (await api.appUpdateRestart(false).catch((e) => e)) as CmdError
    expect(err.code).toBe('confirm_restart')
    expect(err.message).toMatch(/^Restarting now will close 1 open browser\./)
    await api.appUpdateRestart(true)
    expect((await api.appUpdateState()).currentVersion).toBe('0.2.0')
  })

  it('ready, below minimum, off and manual scenarios', async () => {
    expect((await (await mockFor('settings-update-ready')).appUpdateState()).status).toEqual({ state: 'ready', version: '0.2.0' })
    const req = await (await mockFor('update-required')).appUpdateState()
    expect(req.required).toEqual({ minSupported: '0.2.0', latest: '0.2.0' })
    const off = await mockFor('settings-update-off')
    expect((await off.appUpdateCheck()).status).toEqual({ state: 'off' })
    const manual = await (await mockFor('settings-update-manual')).appUpdateState()
    expect(manual.installKind).toBe('manual')
    expect(updateAction(manual)).toBe('page')
  })

  it('automatic download off: the person downloads it', async () => {
    const api = await mockFor('settings-update-available')
    expect((await api.appUpdateState()).autoDownload).toBe(false)
    const v = await api.appUpdateDownload()
    expect(v.status).toEqual({ state: 'ready', version: '0.2.0' })
    expect((await api.appUpdateSetAuto(true)).autoDownload).toBe(true)
  })
})

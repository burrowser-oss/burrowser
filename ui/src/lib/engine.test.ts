import { afterEach, describe, expect, it, vi } from 'vitest'
import type { KernelCatalog, KernelDownload, KernelEvent, KernelInstalled } from '../bridge/types'
import { applyKernelEvent, autoUpdateHint, checkResult, downloadTitle, engineRow, lastChecked, openWait, percent, progressText, withoutStaleWait } from './engine'

async function mockFor(scenario: string) {
  vi.stubGlobal('location', { search: `?scenario=${scenario}&fast` })
  const { mockApi } = await import('../bridge/mock')
  return mockApi()
}

afterEach(() => {
  vi.unstubAllGlobals()
})

const MB = 1_000_000
const first: KernelDownload = { first: true, received: 205 * MB, total: 540 * MB }

function inst(patch: Partial<KernelInstalled>): KernelInstalled {
  return { id: '158.0.1.1-b1', version: '158.0.1.1', label: 'Chrome 158', sizeBytes: 512 * MB, active: false, pending: false, pinned: false, previous: false, inUse: false, ...patch }
}

function cat(installed: KernelInstalled[], patch: Partial<KernelCatalog> = {}): KernelCatalog {
  return { managed: true, active: installed.find((k) => k.active)?.id ?? null, autoUpdate: true, installed, available: [], ...patch }
}

describe('engine download wording', () => {
  it('shows progress for the first download', () => {
    expect(downloadTitle(first)).toBe('Getting the browser engine ready')
    expect(percent(first)).toBe(37)
    expect(progressText(first)).toBe('205 MB of 540 MB')
    expect(progressText({ first: true, received: 0 })).toBe('Starting the download')
    expect(percent({ first: true, received: 3 })).toBeNull()
  })

  it('the "still downloading" notice goes once the engine is ready, others stay', () => {
    const list: { id: number; about?: 'engine' }[] = [{ id: 1, about: 'engine' }, { id: 2 }]
    expect(withoutStaleWait(list, first)).toBe(list)
    expect(withoutStaleWait(list, null)).toEqual([{ id: 2 }])
    const others: typeof list = [{ id: 2 }]
    expect(withoutStaleWait(others, null)).toBe(others)
  })

  it('a failure names the reason', () => {
    const failed = { ...first, error: "Burrowser couldn't reach the download server. Check your internet connection, then try again." }
    expect(downloadTitle(failed)).toBe("The browser engine didn't download")
    expect(downloadTitle({ ...failed, first: false })).toBe("The engine update didn't download")
    expect(downloadTitle({ first: false, received: 1, version: '159.0.1.1' })).toBe('Downloading version 159.0.1.1')
  })

  it('opening a browser waits only for the first download', () => {
    expect(openWait(first)).toBe('Burrowser is still getting the browser engine ready (37%). Open the browser again when the download finishes.')
    expect(openWait({ ...first, error: 'x' })).toBeNull()
    expect(openWait({ ...first, first: false })).toBeNull()
    expect(openWait(null)).toBeNull()
  })

  it('follows bw://kernel events', () => {
    const p: KernelEvent = { kind: 'progress', download: first }
    expect(applyKernelEvent(p)).toEqual(first)
    expect(applyKernelEvent({ kind: 'done', version: '158.0.1.1' })).toBeNull()
    expect(applyKernelEvent({ kind: 'failed', download: { ...first, error: 'x' } })?.error).toBe('x')
  })

  it('says when it last checked', () => {
    expect(lastChecked(null)).toBe('Not checked yet')
    expect(lastChecked(1_000_000 - 3 * 3_600_000, 1_000_000)).toBe('Last checked 3 hours ago')
  })
})

describe('installed engine rows', () => {
  it('the version in use can not be removed', () => {
    const r = engineRow(inst({ active: true }))
    expect(r.pills.map((p) => p.text)).toEqual(['In use'])
    expect(r.keep).toBe('Burrowser uses this version now.')
    expect(r.detail).toBe('Chrome 158, 512 MB')
  })

  it('a version a browser still runs on can not be removed', () => {
    const r = engineRow(inst({ inUse: true }))
    expect(r.pills.map((p) => p.text)).toEqual(['In use'])
    expect(r.keep).toBe('A browser is still running on this version.')
  })

  it('a pinned version waiting for the next browser, and the one kept to go back to', () => {
    const r = engineRow(inst({ pending: true, pinned: true }))
    expect(r.pills.map((p) => p.text)).toEqual(['Next to open', 'Pinned'])
    expect(r.keep).toBeNull()
    expect(r.note).toBe('Browsers switch to it the next time none is open.')
    expect(engineRow(inst({ previous: true, sizeBytes: null })).note).toBe('Kept in case a newer version fails to start.')
    expect(engineRow(inst({ sizeBytes: null })).detail).toBe('Chrome 158')
  })

  it('the automatic update hint follows the switch and the pin', () => {
    expect(autoUpdateHint({ autoUpdate: true, pinned: null })).toBe('Burrowser downloads new versions in the background and switches to them the next time no browser is open.')
    expect(autoUpdateHint({ autoUpdate: true, pinned: 'x' })).toContain('downloads updates but stays on that version')
    // Off: the shell downloads nothing, so the hint must not say it does
    expect(autoUpdateHint({ autoUpdate: false, pinned: 'x' })).toBe('A version is pinned under Advanced. Burrowser stays on it.')
    expect(autoUpdateHint({ autoUpdate: false, pinned: null })).not.toContain('downloads')
  })

  it('check for updates says what it found', () => {
    const a = inst({ active: true })
    const b = inst({ id: '159.0.1.1-b1', version: '159.0.1.1', pending: true })
    expect(checkResult(cat([a]), cat([b, a])).title).toBe('Version 159.0.1.1 is ready')
    expect(checkResult(cat([a]), cat([a])).title).toBe('The browser engine is up to date')
    const off = cat([a], { autoUpdate: false, available: [{ id: b.id, version: b.version, label: 'Chrome 159', installed: false }] })
    expect(checkResult(cat([a]), off).title).toBe('Version 159.0.1.1 is available')
  })
})

describe('first run without an engine (mock bridge)', () => {
  it('downloads while the person makes a profile; opening a browser waits until it is ready', async () => {
    const api = await mockFor('onboarding-engine')
    const events: KernelEvent[] = []
    api.on('bw://kernel', (e) => events.push(e))
    const snap = await api.appState()
    expect(snap.onboarded).toBe(false)
    expect(snap.kernelDownload?.first).toBe(true)
    expect((await api.kernelStatus()).found).toBe(false)

    // Create profile works during the download.
    const [made] = await api.createIdentity({ name: 'Work' })
    expect(made.name).toBe('Work')
    const refused = await api.browserOpen(made.id).then(
      () => null,
      (e: { code: string; message: string }) => e,
    )
    expect(refused?.code).toBe('engine_downloading')
    expect(refused?.message).toContain('still getting the browser engine ready')

    await vi.waitFor(() => expect(events.at(-1)?.kind).toBe('done'), { timeout: 3000 })
    expect(events.filter((e) => e.kind === 'progress').length).toBeGreaterThan(1)
    expect((await api.appState()).kernelDownload).toBeNull()
    expect((await api.kernelStatus()).found).toBe(true)
    expect((await api.browserOpen(made.id)).some((b) => b.identityId === made.id)).toBe(true)
  })

  it('a failed download shows the reason and Try again downloads it', async () => {
    const api = await mockFor('onboarding-engine-failed')
    const d = (await api.appState()).kernelDownload
    expect(d?.error).toContain("couldn't reach the download server")
    expect(openWait(d)).toBeNull()
    const after = await api.kernelCheckUpdates()
    expect(after.installed.map((k) => k.active)).toEqual([true])
    expect((await api.appState()).kernelDownload).toBeNull()
  })
})

describe('Settings browser engine (mock bridge)', () => {
  it('lists versions; the one in use stays; Use this version pins one; the switch saves', async () => {
    const api = await mockFor('settings')
    const c = await api.kernelCatalog()
    expect(c.managed).toBe(true)
    expect(c.lastCheckedAt).toBeTruthy()
    expect(c.installed.map((k) => [k.version, k.active, k.previous])).toEqual([
      ['158.0.8127.37', true, false],
      ['158.0.8098.12', false, true],
    ])
    const refused = await api.kernelRemove(c.active!).then(
      () => null,
      (e: { code: string }) => e.code,
    )
    expect(refused).toBe('kernel_active')

    const pinned = await api.kernelUse('158.0.8098.12-b1')
    expect(pinned.pinned).toBe('158.0.8098.12-b1')
    expect(pinned.installed.find((k) => k.pinned)?.pending).toBe(true)
    expect((await api.kernelUse(null)).pinned).toBeNull()

    const fresh = await api.kernelInstall('159.0.8190.4-b1')
    expect(fresh.pinned).toBe('159.0.8190.4-b1')
    expect(fresh.available.find((r) => r.id === '159.0.8190.4-b1')?.installed).toBe(true)

    const removed = await api.kernelRemove('158.0.8098.12-b1')
    expect(removed.installed.some((k) => k.id === '158.0.8098.12-b1')).toBe(false)

    expect(await api.kernelSetAutoUpdate(false)).toBe(false)
    expect((await api.kernelCatalog()).autoUpdate).toBe(false)
    const checked = await api.kernelCheckUpdates()
    expect(checked.lastCheckedAt).toBeGreaterThan(c.lastCheckedAt!)
  })
})

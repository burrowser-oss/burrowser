import { afterEach, describe, expect, it, vi } from 'vitest'
import type { BrowserView, IdentityView } from '../bridge/types'
import { browserPill, agentDisplayName, agentIsUsing, browserLabel, changedSessions, deviceLine, fingerprintIntro, closingAgent, thumbKey, formatBytes, geoSourceLine, notRunning, openProfiles, pageLine, passwordState, proxyForm, proxyInput, proxyTestLine, siteInitial, startPolling, usingLine, deviceName, deviceNote } from './browsers'
import { setCurrentT, tEn } from '../i18n/core'

const b = (p: Partial<BrowserView>): BrowserView => ({
  sessionId: 's',
  identityId: 'i',
  identityName: 'Work',
  tone: 0,
  shown: false,
  openedBy: { kind: 'person' },
  status: 'tucked',
  startedAt: 0,
  ...p,
})

describe('who is using a browser', () => {
  it('prefers the running conversation, then who opened it', () => {
    const you = () => 'Opened by you'
    expect(usingLine(b({ agent: 'Claude Code', openedBy: { kind: 'person' } }), you)).toBe('Claude Code is using it')
    expect(usingLine(b({}), you)).toBe('Opened by you')
    expect(usingLine(b({ openedBy: { kind: 'agent', name: 'claude-code' } }), you)).toBe('Claude Code is using it')
    expect(usingLine(b({ openedBy: { kind: 'agent', name: 'my-bot' } }), you)).toBe('my-bot is using it')
    expect(usingLine(b({ openedBy: { kind: 'agent' } }), you)).toBe('An agent is using it')
    expect(usingLine(b({ agent: 'codex', openedBy: { kind: 'person' } }), you)).toBe('Codex is using it')
    // waiting: whole sentences, no fallback word put into another sentence
    expect(usingLine(b({ status: 'needs', agent: 'codex' }), you)).toBe('Codex is waiting on you')
    expect(usingLine(b({ status: 'needs', openedBy: { kind: 'agent' } }), you)).toBe('An agent is waiting on you')
    expect(usingLine(b({ status: 'needs' }), you)).toBe('Waiting on you')
    expect(agentDisplayName('  ')).toBeNull()
  })
  it('asks before closing only when an agent may be using it', () => {
    expect(agentIsUsing(b({}))).toBe(false)
    expect(agentIsUsing(b({ openedBy: { kind: 'agent' } }))).toBe(true)
    expect(agentIsUsing(b({ status: 'needs' }))).toBe(true)
    expect(agentIsUsing(b({ agent: 'Codex' }))).toBe(true)
  })
})

describe('cards', () => {
  it('describe the page', () => {
    expect(pageLine(b({ url: 'about:blank', title: 'x' }))).toEqual({ title: 'Blank page', host: null })
    expect(pageLine(b({ url: 'https://a.example/', host: 'a.example', title: ' ' }))).toEqual({ title: 'a.example', host: 'a.example' })
    expect(pageLine(b({ url: 'https://a.example/', host: 'a.example', title: 'Inbox' })).title).toBe('Inbox')
  })
  it('list identities that are not running, newest first', () => {
    const ids = [
      { id: 'a', name: 'A', createdAt: 1, lastUsedAt: 5, tone: 0, status: 'idle' },
      { id: 'b', name: 'B', createdAt: 9, tone: 0, status: 'idle' },
      { id: 'c', name: 'C', createdAt: 1, tone: 0, status: 'working', running: true },
      { id: 'd', name: 'D', createdAt: 1, tone: 0, status: 'idle' },
    ] as IdentityView[]
    expect(notRunning(ids, [b({ identityId: 'd' })]).map((i) => i.id)).toEqual(['b', 'a'])
  })
  it('format sizes and site initials', () => {
    expect(formatBytes(512)).toBe('512 bytes')
    expect(formatBytes(6_400_000)).toBe('6.4 MB')
    expect(formatBytes(241_000_000)).toBe('241 MB')
    expect(formatBytes(1_000_000_000)).toBe('1 GB')
    expect(siteInitial('www.github.com')).toBe('G')
    expect(siteInitial('--')).toBe('?')
  })
})

describe('proxy form', () => {
  const saved = { scheme: 'http' as const, host: 'p.example', port: 8080, username: 'me', hasPassword: true }
  it('round-trips a saved proxy and keeps the saved password unless it is replaced or removed', () => {
    const f = proxyForm(saved)
    expect(f).toMatchObject({ mode: 'http', host: 'p.example', port: '8080', username: 'me', password: '', clearPassword: false })
    // untouched password field: undefined, which keeps the saved one
    expect(proxyInput(f)).toEqual({ ok: true, input: { scheme: 'http', host: 'p.example', port: 8080, username: 'me', password: undefined } })
    expect(proxyInput({ ...f, password: 'new' })).toMatchObject({ input: { username: 'me', password: 'new' } })
    expect(proxyInput({ ...f, clearPassword: true })).toMatchObject({ input: { username: 'me', password: '' } })
    // no user name: no credentials at all
    expect(proxyInput({ ...f, username: '  ' })).toMatchObject({ input: { username: null, password: null } })
  })
  it('accepts a pasted address and checks host and port', () => {
    const f = { ...proxyForm(null), mode: 'socks5' as const, host: 'socks5://10.0.0.2:1080', port: '' }
    expect(proxyInput(f)).toEqual({ ok: true, input: { scheme: 'socks5', host: '10.0.0.2', port: 1080, username: null, password: null } })
    expect(proxyInput({ ...f, host: '', port: '70000' })).toEqual({
      ok: false,
      errors: { host: 'Enter the proxy host, for example proxy.example.com.', port: 'Use a number from 1 to 65535.' },
    })
    expect(proxyInput({ ...f, host: 'a b', port: '1' })).toMatchObject({ ok: false, errors: { host: expect.any(String) } })
    expect(proxyInput({ ...f, mode: 'none' })).toEqual({ ok: true, input: null })
    // SOCKS5 takes a user name and password too
    expect(proxyInput({ ...f, username: ' me ', password: 'p@ss:word!' })).toMatchObject({ input: { username: 'me', password: 'p@ss:word!' } })
  })
  it('checks what the engine can carry in a user name and password', () => {
    const f = { ...proxyForm(null), mode: 'http' as const, host: 'p.example', port: '8080' }
    expect(proxyInput({ ...f, password: 'pw' })).toMatchObject({ ok: false, errors: { username: 'Enter the user name that goes with this password.' } })
    expect(proxyInput({ ...f, username: 'a:b' })).toMatchObject({ ok: false, errors: { username: expect.any(String) } })
    for (const pw of ['a b', 'a;b', 'a,b', 'a=b', 'pä']) {
      expect(proxyInput({ ...f, username: 'me', password: pw })).toMatchObject({ ok: false, errors: { password: expect.any(String) } })
    }
    expect(proxyInput({ ...f, username: 'me', password: 'x'.repeat(256) })).toMatchObject({ ok: false, errors: { password: expect.any(String) } })
  })
  it('says what happens to the saved password', () => {
    const f = proxyForm(saved)
    expect(passwordState(saved, f)).toBe('saved')
    expect(passwordState(saved, { ...f, password: 'new' })).toBe('typed')
    expect(passwordState(saved, { ...f, clearPassword: true })).toBe('removed')
    expect(passwordState(saved, { ...f, username: '' })).toBe('none')
    expect(passwordState({ ...saved, hasPassword: false, passwordUnreadable: true }, f)).toBe('unreadable')
    expect(passwordState({ ...saved, hasPassword: false }, f)).toBe('none')
    expect(passwordState(null, proxyForm(null))).toBe('none')
  })
  it('describes a proxy test result in one line', () => {
    const exit = { ip: '203.0.113.7', country: 'Portugal', countryCode: 'PT', city: 'Lisbon', timezone: 'Europe/Lisbon', languages: ['pt-PT'] }
    expect(proxyTestLine({ status: 'ok', exit, latencyMs: 182 })).toBe('Exit IP 203.0.113.7 · Lisbon, Portugal · 182 ms')
    expect(proxyTestLine({ status: 'ok', exit: { ...exit, city: '', country: '' }, latencyMs: 9 })).toBe('Exit IP 203.0.113.7 · PT · 9 ms')
    expect(proxyTestLine({ status: 'failed', reason: 'auth_failed', message: 'The proxy didn\'t accept the user name or password.' })).toBe(
      "The proxy didn't accept the user name or password.",
    )
  })
  it('follows the proxy in the mock, and an unreachable proxy opens nothing', async () => {
    vi.stubGlobal('location', { search: '?scenario=identity-idle&fast' })
    const { mockApi } = await import('../bridge/mock')
    const api = mockApi()
    const made = (await api.createIdentity({ name: 'Geo check' })).at(-1)!
    expect((await api.identityDetail(made.id)).persona).toMatchObject({ geoSource: 'computer', geoPlace: null })
    const d = await api.identitySetProxy(made.id, { scheme: 'http', host: 'proxy.example', port: 8080 })
    expect(d.persona).toMatchObject({ geoSource: 'proxy', geoPlace: 'Lisbon, Portugal', timezone: 'Europe/Lisbon' })
    await api.identitySetProxy(made.id, { scheme: 'http', host: 'down.example', port: 8080 })
    const refused = await api.browserOpen(made.id).then(
      () => null,
      (e: { code: string; message: string }) => e,
    )
    expect(refused?.code).toBe('proxy_unreachable')
    expect(refused?.message).toMatch(/^Couldn't reach the proxy for Geo check at down\.example:8080/)
    vi.unstubAllGlobals()
  })
  it('says where the time zone and language come from', () => {
    expect(geoSourceLine({ geoSource: 'proxy', geoPlace: 'Lisbon, Portugal' })).toBe("From the proxy's location (Lisbon, Portugal)")
    expect(geoSourceLine({ geoSource: 'proxy', geoPlace: null })).toBe("From the proxy's location, looked up when the browser opens")
    expect(geoSourceLine({ geoSource: 'network', geoPlace: 'Lisbon, Portugal' })).toBe("From this computer's location (Lisbon, Portugal)")
    expect(geoSourceLine({ geoSource: 'computer' })).toBe('From this computer')
  })
})

describe('closing and thumbnails', () => {
  it('names the agent only when one is known', () => {
    expect(closingAgent(b({ agent: 'codex' }))).toBe('Codex')
    expect(closingAgent(b({ openedBy: { kind: 'agent', name: 'claude-code' } }))).toBe('Claude Code')
    expect(closingAgent(b({ openedBy: { kind: 'agent' } }))).toBeNull()
    expect(closingAgent(b({ status: 'needs' }))).toBeNull()
  })
  it('fetch only new or changed pages', () => {
    const one = b({ sessionId: 'a', url: 'https://x.example/', title: 'X' })
    const two = b({ sessionId: 'b', url: 'https://y.example/', title: 'Y' })
    const seen = { a: thumbKey(one) }
    expect(changedSessions(seen, [one, two]).map((x) => x.sessionId)).toEqual(['b'])
    expect(changedSessions(seen, [{ ...one, title: 'X2' }]).map((x) => x.sessionId)).toEqual(['a'])
  })
})

describe('thumbnail polling', () => {
  afterEach(() => vi.useRealTimers())
  it('refreshes every 3 s only while active, and stops', async () => {
    vi.useFakeTimers()
    let active = true
    const tick = vi.fn(async () => {})
    const stop = startPolling(tick, () => active, 3000)
    await vi.advanceTimersByTimeAsync(0)
    expect(tick).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(3000)
    expect(tick).toHaveBeenCalledTimes(2)
    active = false
    await vi.advanceTimersByTimeAsync(9000)
    expect(tick).toHaveBeenCalledTimes(2)
    active = true
    await vi.advanceTimersByTimeAsync(3000)
    expect(tick).toHaveBeenCalledTimes(3)
    stop()
    await vi.advanceTimersByTimeAsync(9000)
    expect(tick).toHaveBeenCalledTimes(3)
  })
  it('can wait one interval before the first tick', async () => {
    vi.useFakeTimers()
    const tick = vi.fn(async () => {})
    const stop = startPolling(tick, () => true, 3000, false)
    await vi.advanceTimersByTimeAsync(2999)
    expect(tick).toHaveBeenCalledTimes(0)
    await vi.advanceTimersByTimeAsync(1)
    expect(tick).toHaveBeenCalledTimes(1)
    stop()
  })
  it('keeps going after a failed refresh', async () => {
    vi.useFakeTimers()
    const tick = vi.fn(async () => {
      throw new Error('x')
    })
    const stop = startPolling(tick, () => true, 3000)
    await vi.advanceTimersByTimeAsync(6000)
    expect(tick).toHaveBeenCalledTimes(3)
    stop()
  })
})

describe('fingerprint section', () => {
  it('says what sites see for each device', () => {
    expect(fingerprintIntro({ device: 'Same as this computer', gpu: null }, 'Work')).toMatch(/^Sites see an ordinary Chrome on this computer: the same system, screen and hardware you use\./)
    expect(fingerprintIntro({ device: 'Windows PC', gpu: 'ANGLE (NVIDIA...)' }, 'Work')).toMatch(/^Sites see Chrome on a Windows PC: its own system, screen, hardware and graphics card\. Its time zone/)
    expect(fingerprintIntro({ device: 'Android phone (SM-S918U)', gpu: 'ANGLE (Qualcomm...)' }, 'Phone')).toMatch(/^Sites see Chrome on an Android phone: /)
    expect(fingerprintIntro({ device: 'Mac', gpu: null }, 'Work')).toMatch(/^Sites see Chrome on a Mac: its own system, with the screen and hardware of this computer\./)
    expect(fingerprintIntro({ device: 'Windows PC', gpu: 'x' }, 'Work')).toContain('its own device fingerprint')
  })
  it('says where the device came from', () => {
    expect(deviceLine({ device: 'Windows PC', deviceOrigin: 'library' })).toBe('Windows PC from the device library')
    expect(deviceLine({ device: 'Windows PC', deviceOrigin: 'generated' })).toBe('Windows PC, generated')
    expect(deviceLine({ device: 'Android phone (SM-S918U)', deviceOrigin: 'builtin' })).toBe('Android phone (SM-S918U), built into Burrowser')
    expect(deviceLine({ device: 'Same as this computer', deviceOrigin: null })).toBe('Same as this computer')
    expect(deviceLine({ device: 'Mac' })).toBe('Mac')
  })
  it('names the Chrome major the user agent shows', () => {
    expect(browserLabel({ uaMajor: 160, browserVersion: '158.0.8127.37' })).toBe('Chrome 160')
    expect(browserLabel({ uaMajor: null, browserVersion: '158.0.8127.37' })).toBe('Chrome 158')
    expect(browserLabel({ uaMajor: null, browserVersion: null })).toBe('Chrome')
  })
})

describe('openProfiles', () => {
  const id = (p: Partial<IdentityView>) => ({ id: 'x', name: 'X', status: 'idle', running: false, ...p }) as IdentityView
  it('lists only profiles with a browser open, the most recently opened first, up to the limit', () => {
    const ids = [id({ id: 'a' }), id({ id: 'b' }), id({ id: 'c' }), id({ id: 'd' })]
    const bs = [b({ sessionId: '1', identityId: 'a', startedAt: 10 }), b({ sessionId: '2', identityId: 'c', startedAt: 30 }), b({ sessionId: '3', identityId: 'd', startedAt: 20 })]
    const r = openProfiles(ids, bs, 2)
    expect(r.shown.map((i) => i.id)).toEqual(['c', 'd'])
    expect(r.more).toBe(1)
  })
  it('keeps a profile that reports itself running before the browser list has it', () => {
    const r = openProfiles([id({ id: 'a', running: true }), id({ id: 'b' })], [])
    expect(r.shown.map((i) => i.id)).toEqual(['a'])
  })
})

describe('translated text', () => {
  const fr = (key: string, vars?: Record<string, string | number>) =>
    ({ 'browsers.blankPage': 'Page vide', 'browsers.loadingPage': 'Chargement', 'common.status.needs': 'Besoin de vous', 'browsers.meta.waitingAgent': 'Un agent vous attend', 'newProfile.device.android': 'Téléphone Android', 'newProfile.device.windows': 'PC Windows', 'proxy.error.port': 'Entrez le port.' })[key] ?? key + JSON.stringify(vars ?? {})
  it('pageLine and browserPill use the given t', () => {
    expect(pageLine({ url: 'about:blank', title: null, host: null }, fr).title).toBe('Page vide')
    expect(pageLine({ url: 'https://a.example/', title: ' ', host: '' }, fr).title).toBe('Chargement')
    expect(browserPill('needs', fr).text).toBe('Besoin de vous')
    expect(usingLine({ agent: null, openedBy: { kind: 'agent' }, status: 'needs' }, () => '', fr)).toBe('Un agent vous attend')
  })
  it('device names show in the language, keeping the model; unknown names as is', () => {
    expect(deviceName('Android phone (SM-S918U)', fr)).toBe('Téléphone Android (SM-S918U)')
    expect(deviceName('Windows PC', fr)).toBe('PC Windows')
    expect(deviceName('Linux box', fr)).toBe('Linux box')
    expect(deviceName('Mac')).toBe('Mac')
    expect(deviceLine({ device: 'Windows PC', deviceOrigin: 'generated' }, fr)).toBe('profile.device.generated{"device":"PC Windows"}')
    expect(fingerprintIntro({ device: 'Android phone (SM-S918U)', gpu: null }, 'Phone', fr)).toBe('profile.intro.noGpu.an{"name":"Phone","device":"Téléphone Android"}')
  })
  it('device notes show in the language; unknown text as is', () => {
    const notes = {
      android: 'This profile looks like an Android phone. Fonts and some graphics details still come from this computer.',
      windows: 'This profile looks like a Windows PC. Fonts and some graphics details still come from this computer.',
      mac: 'This profile looks like a Mac. Its screen, hardware, fonts and graphics still come from this computer.',
      linux: 'This profile looks like a Linux computer. Its screen, hardware, fonts and graphics still come from this computer.',
    }
    for (const [kind, text] of Object.entries(notes)) {
      expect(deviceNote(text, fr)).toBe(`profile.fp.deviceNote.${kind}{}`)
      // English reads as the engine's own text
      expect(deviceNote(text)).toBe(text)
    }
    expect(deviceNote('Something new.', fr)).toBe('Something new.')
  })
  it('a failed proxy test is worded from its code, with the proxy that was tested', () => {
    const failed = (reason: 'cannot_connect' | 'auth_failed' | 'timeout' | 'lookup_failed', message = 'engine text') => ({ status: 'failed' as const, reason, message })
    const px = { host: 'p.example', port: 8080, username: null }
    expect(proxyTestLine(failed('cannot_connect'), fr, px)).toBe('proxy.test.failed.cannotConnect{"host":"p.example","port":8080}')
    expect(proxyTestLine(failed('auth_failed'), fr, px)).toBe('proxy.test.failed.authNeeded{}')
    expect(proxyTestLine(failed('auth_failed'), fr, { ...px, username: 'me' })).toBe('proxy.test.failed.authRejected{}')
    expect(proxyTestLine(failed('timeout'), fr, px)).toBe('proxy.test.failed.timeout{}')
    const lookup = "Burrowser couldn't look up the proxy's location (no answer). Try again in a moment."
    expect(proxyTestLine(failed('lookup_failed', lookup), fr, px)).toBe('proxy.test.failed.lookupFailed{"detail":"no answer"}')
    expect(proxyTestLine(failed('lookup_failed', 'other words'), fr, px)).toBe('other words')
    // English matches the engine's wording
    expect(proxyTestLine(failed('cannot_connect'), undefined, px)).toBe(
      "Burrowser couldn't connect through the proxy at p.example:8080. Check the host and port, and that the proxy is running.",
    )
    expect(proxyTestLine(failed('lookup_failed', lookup), undefined, px)).toBe(lookup)
  })
  it('an error with nothing to show reads in the current language', async () => {
    vi.stubGlobal('location', { search: '?fast' })
    const { errorText } = await import('../bridge')
    expect(errorText(42)).toBe('Burrowser hit an unexpected problem. Try again.')
    setCurrentT(fr)
    try {
      expect(errorText(null)).toBe('err.unexpected{}')
      expect(errorText({ code: 'x', message: 'given' })).toBe('given')
    } finally {
      setCurrentT(tEn)
      vi.unstubAllGlobals()
    }
  })
  it('proxyInput errors use the given t', () => {
    const r = proxyInput({ ...proxyForm(null), mode: 'http', host: 'p.example' }, fr)
    expect(r).toMatchObject({ ok: false, errors: { port: 'Entrez le port.' } })
  })
})

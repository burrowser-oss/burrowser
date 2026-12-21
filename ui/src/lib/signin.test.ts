import { afterEach, describe, expect, it, vi } from 'vitest'
import type { AppSnapshot } from '../bridge/types'
import { createDialogStack } from './dialogStack'
import { showSignInSheet, signInUrl } from './signin'

// The mock bridge mirrors the shell: signed out, Open brings up the sign-in sheet and waits.
async function mockFor(scenario: string) {
  vi.stubGlobal('location', { search: `?scenario=${scenario}` })
  const { mockApi } = await import('../bridge/mock')
  const { isSignInCancel } = await import('../bridge/index')
  return { api: mockApi(), isSignInCancel }
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('sign-in when a browser has to start', () => {
  it('signed out, the main UI works and nothing asks for sign-in yet', async () => {
    const { api } = await mockFor('signed-out')
    expect(await api.accountGet()).toEqual({ state: 'out' })
    const snap = await api.appState()
    expect(snap.signIn).toBeNull()
    expect(snap.handoff).toBeNull()
    expect((await api.identities()).length).toBeGreaterThan(0)
    expect((await api.createIdentity({ name: 'Travel' })).some((i) => i.name === 'Travel')).toBe(true)
  })

  it('Open waits for the sheet and goes on after sign-in', async () => {
    const { api } = await mockFor('signed-out')
    const states: AppSnapshot[] = []
    api.on('bw://state', (s) => states.push(s))
    const [first] = await api.identities()
    const opening = api.browserOpen(first.id)
    await new Promise((r) => setTimeout(r, 0))
    expect(states.at(-1)?.signIn).toBe('person')
    expect(states.at(-1)?.handoff).toBeNull()
    await api.signIn('bk_live_0123456789abcdef0123456789abcdef')
    expect(states.at(-1)?.signIn).toBeNull()
    const browsers = await opening
    expect(browsers.some((b) => b.identityId === first.id)).toBe(true)
  })

  it('closing the sheet cancels the Open quietly', async () => {
    const { api, isSignInCancel } = await mockFor('signed-out')
    const [first] = await api.identities()
    const opening = api.browserOpen(first.id).then(
      () => null,
      (e: unknown) => e,
    )
    await new Promise((r) => setTimeout(r, 0))
    await api.signInDismiss()
    const err = await opening
    expect(isSignInCancel(err)).toBe(true)
    expect(isSignInCancel({ code: 'concurrency_limit', message: 'x' })).toBe(false)
    expect(await api.browsers()).toEqual([])
  })

  it('an agent waiting shows like a handoff until the person signs in', async () => {
    const { api } = await mockFor('signin')
    const snap = await api.appState()
    expect(snap.signIn).toBe('agent')
    expect(snap.handoff).toMatchObject({ kind: 'signin', title: 'Sign in to Burrowser', primary: 'Sign in' })
    await api.signIn('bk_live_0123456789abcdef0123456789abcdef')
    const after = await api.appState()
    expect(after.signIn).toBeNull()
    expect(after.handoff).toBeNull()
  })
})

describe('stacked dialogs', () => {
  it('only the topmost dialog takes Escape', () => {
    const stack = createDialogStack()
    const sheet = {}
    const confirm = {}
    const popSheet = stack.push(sheet)
    const popConfirm = stack.push(confirm)
    expect(stack.isTop(confirm)).toBe(true)
    expect(stack.isTop(sheet)).toBe(false)
    popConfirm()
    expect(stack.isTop(sheet)).toBe(true)
    popSheet()
    expect(stack.size()).toBe(0)
    expect(stack.isTop(sheet)).toBe(false)
  })

  it('Escape on the link confirm declines the link and leaves the sign-in prompt pending', async () => {
    const { api } = await mockFor('signin')
    const stack = createDialogStack()
    // the two document listeners as Dialog registers them: sheet first, link confirm on top
    const closes: string[] = []
    const listener = (token: object, close: () => void) => (key: string) => {
      if (!stack.isTop(token) || key !== 'Escape') return
      close()
    }
    const sheet = {}
    const confirm = {}
    stack.push(sheet)
    const popConfirm = stack.push(confirm)
    const listeners = [
      listener(sheet, () => {
        closes.push('sheet')
        void api.signInDismiss()
      }),
      listener(confirm, () => {
        closes.push('confirm')
        popConfirm()
        void api.confirmLink(false)
      }),
    ]
    listeners.forEach((l) => l('Escape'))
    await new Promise((r) => setTimeout(r, 0))
    expect(closes).toEqual(['confirm'])
    expect((await api.appState()).signIn).toBe('agent')
    expect(await api.accountGet()).toEqual({ state: 'out' })
  })
})

describe('when the sign-in sheet comes up by itself', () => {
  const up = (prompt: 'agent' | 'person' | null, person: boolean, handoff: 'signin' | 'captcha' | undefined, shown = false) =>
    showSignInSheet({ prompt, person, handoff, shown })

  it('always for the person, for an agent alone only when no browser handoff is active', () => {
    expect(up('person', true, 'captcha')).toBe(true)
    expect(up('agent', false, 'signin')).toBe(true)
    expect(up('agent', false, 'captcha')).toBe(false)
    expect(up(null, false, undefined)).toBe(false)
  })

  it("the person's Open next to an agent's wait raises it during a captcha handoff", () => {
    expect(up('agent', true, 'captcha')).toBe(true)
  })

  it('a handoff starting never takes away a sheet that is up; the prompt ending does', () => {
    expect(up('agent', false, 'captcha', true)).toBe(true)
    expect(up(null, false, 'captcha', true)).toBe(false)
  })

  it('the mock reports the person among the waiters next to an agent', async () => {
    const { api } = await mockFor('signin')
    const [first] = await api.identities()
    const opening = api.browserOpen(first.id).catch(() => null)
    await new Promise((r) => setTimeout(r, 0))
    const snap = await api.appState()
    expect(snap.signIn).toBe('agent')
    expect(snap.signInPerson).toBe(true)
    await api.signIn('bk_live_0123456789abcdef0123456789abcdef')
    await opening
    expect((await api.appState()).signInPerson).toBe(false)
  })
})

describe('default server', () => {
  it('the mock reports the debug-build default and starts on it', async () => {
    const { api } = await mockFor('signed-out')
    const snap = await api.appState()
    expect(snap.defaultServerUrl).toBe('http://127.0.0.1:8787')
    expect(snap.serverUrl).toBe(snap.defaultServerUrl)
  })
})

describe('signInUrl', () => {
  it('marks the page as opened by the app', () => {
    expect(signInUrl('https://burrowser.com', 'login')).toBe('https://burrowser.com/login?app=1')
    expect(signInUrl('http://127.0.0.1:8787', 'register')).toBe('http://127.0.0.1:8787/register?app=1')
  })
})

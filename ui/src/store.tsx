import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import { api, errorText, type AccountState, type AgentInfo, type AppSnapshot, type AppUpdateView, type BrowserView, type IdentityView, type KernelDownload } from './bridge'
import { applyKernelEvent, openWait, withoutStaleWait } from './lib/engine'
import { useI18n } from './i18n'
import type { ToastMsg } from './components/ui'

export type Theme = 'system' | 'light' | 'dark'
const THEME_KEY = 'bw-theme'

export function applyTheme(t: Theme) {
  const el = document.documentElement
  if (t === 'system') el.removeAttribute('data-theme')
  else el.setAttribute('data-theme', t)
}

export function initialTheme(): Theme {
  const q = new URLSearchParams(location.search).get('theme')
  if (q === 'light' || q === 'dark') return q
  const v = localStorage.getItem(THEME_KEY)
  return v === 'light' || v === 'dark' ? v : 'system'
}

interface Ctx {
  snap: AppSnapshot | null
  account: AccountState | null
  identities: IdentityView[] | null
  identitiesError: string | null
  reloadIdentities: () => void
  agents: AgentInfo[] | null
  agentsError: string | null
  detectAgents: () => void
  setIdentities: (l: IdentityView[]) => void
  browsers: BrowserView[] | null
  browsersError: string | null
  reloadBrowsers: () => void
  setBrowsers: (l: BrowserView[]) => void
  toasts: ToastMsg[]
  toast: (t: Omit<ToastMsg, 'id'>) => void
  dismiss: (id: number) => void
  theme: Theme
  setTheme: (t: Theme) => void
  /** The engine download in progress, or the last one that failed. */
  engineDownload: KernelDownload | null
  /** True (and says why) when opening a browser has to wait for the first engine download. */
  waitForEngine: () => boolean
  /** Burrowser's own update; null until the first answer. */
  appUpdate: AppUpdateView | null
  setAppUpdate: (v: AppUpdateView) => void
}

const C = createContext<Ctx | null>(null)

export function useApp(): Ctx {
  const c = useContext(C)
  if (!c) throw new Error('useApp outside provider')
  return c
}

export function AppProvider({ children }: { children: ReactNode }) {
  const { t } = useI18n()
  const [snap, setSnap] = useState<AppSnapshot | null>(null)
  const [account, setAccount] = useState<AccountState | null>(null)
  const [identities, setIdentities] = useState<IdentityView[] | null>(null)
  const [identitiesError, setIdentitiesError] = useState<string | null>(null)
  const [browsers, setBrowsers] = useState<BrowserView[] | null>(null)
  const [browsersError, setBrowsersError] = useState<string | null>(null)
  const [agents, setAgents] = useState<AgentInfo[] | null>(null)
  const [agentsError, setAgentsError] = useState<string | null>(null)
  const [toasts, setToasts] = useState<ToastMsg[]>([])
  const [theme, setThemeState] = useState<Theme>(initialTheme)
  const [engineDownload, setEngineDownload] = useState<KernelDownload | null>(null)
  const [appUpdate, setAppUpdate] = useState<AppUpdateView | null>(null)

  const setTheme = useCallback((t: Theme) => {
    setThemeState(t)
    localStorage.setItem(THEME_KEY, t)
    applyTheme(t)
  }, [])

  const toast = useCallback((t: Omit<ToastMsg, 'id'>) => {
    setToasts((l) => [...l.slice(-2), { ...t, id: Date.now() + Math.random() }])
  }, [])
  const dismiss = useCallback((id: number) => setToasts((l) => l.filter((t) => t.id !== id)), [])

  const reloadIdentities = useCallback(() => {
    setIdentitiesError(null)
    api.identities().then(setIdentities, (e) => setIdentitiesError(errorText(e)))
  }, [])

  const reloadBrowsers = useCallback(() => {
    setBrowsersError(null)
    api.browsers().then(setBrowsers, (e) => setBrowsersError(errorText(e)))
  }, [])

  const detectAgents = useCallback(() => {
    setAgentsError(null)
    setAgents(null)
    api.detectAgents().then(setAgents, (e) => setAgentsError(errorText(e)))
  }, [])

  useEffect(() => {
    applyTheme(theme)
    api.accountGet().then(setAccount, () => setAccount({ state: 'out' }))
    const onSnap = (s: AppSnapshot) => {
      setSnap(s)
      setEngineDownload(s.kernelDownload ?? null)
    }
    api.appState().then(onSnap, () => {})
    api.appUpdateState().then(setAppUpdate, () => {})
    const offs = [
      api.on('bw://state', onSnap),
      api.on('bw://kernel', (ev) => setEngineDownload(applyKernelEvent(ev))),
      api.on('bw://app-update', setAppUpdate),
      api.on('bw://account', setAccount),
      api.on('bw://identities', (l) => {
        setIdentities(l)
        setIdentitiesError(null)
      }),
      api.on('bw://notice', (n) => toast(n)),
      api.on('bw://browsers', (l) => {
        setBrowsers(l)
        setBrowsersError(null)
      }),
      api.on('bw://handed-back', (n) => toast(n)),
    ]
    return () => offs.forEach((o) => o())
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // identities, browsers and agents work signed out too; sign-in is asked for when a browser starts
  useEffect(() => {
    if (account) {
      reloadIdentities()
      reloadBrowsers()
      detectAgents()
    }
  }, [account?.state, reloadIdentities, reloadBrowsers, detectAgents])

  useEffect(() => setToasts((l) => withoutStaleWait(l, engineDownload)), [engineDownload])

  const waitForEngine = useCallback(() => {
    const why = openWait(engineDownload, t)
    if (why) toast({ tone: 'error', title: t('engine.stillDownloading'), body: why, about: 'engine' })
    return why !== null
  }, [engineDownload, toast, t])

  const value = useMemo(
    () => ({
      snap,
      account,
      identities,
      identitiesError,
      reloadIdentities,
      agents,
      agentsError,
      detectAgents,
      setIdentities,
      browsers,
      browsersError,
      reloadBrowsers,
      setBrowsers,
      toasts,
      toast,
      dismiss,
      theme,
      setTheme,
      engineDownload,
      waitForEngine,
      appUpdate,
      setAppUpdate,
    }),
    [snap, account, identities, identitiesError, reloadIdentities, browsers, browsersError, reloadBrowsers, agents, agentsError, detectAgents, toasts, toast, dismiss, theme, setTheme, engineDownload, waitForEngine, appUpdate],
  )
  return <C.Provider value={value}>{children}</C.Provider>
}

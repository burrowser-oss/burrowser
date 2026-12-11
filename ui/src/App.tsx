import { useCallback, useEffect, useState } from 'react'
import { ListChecks, LogIn, MessageSquare, Plug, Settings as SettingsIcon, UserRound } from 'lucide-react'
import { api } from './bridge'
import { Lockup, SplashMark } from './components/brand'
import { Avatar, Toasts, statusText } from './components/ui'
import { useI18n } from './i18n'
import { LinkConfirm } from './components/link'
import { UpdateBanner } from './components/appUpdate'
import { Agents } from './screens/Agents'
import { Chat } from './screens/Chat'
import { Identities } from './screens/Identities'
import { IdentityDetail } from './screens/IdentityDetail'
import { Onboarding } from './screens/Onboarding'
import { Settings } from './screens/Settings'
import { Tasks } from './screens/Tasks'
import { SignInSheet } from './screens/SignIn'
import { EngineDown } from './screens/EngineDown'
import { useApp } from './store'
import { openProfiles } from './lib/browsers'
import { useConversations } from './conversationsStore'
import { SideProjects } from './components/projects'
import { showSignInSheet } from './lib/signin'

type Section = 'tasks' | 'chat' | 'identities' | 'agents' | 'settings'
type Route = { name: Section; taskId?: string; confirmRestart?: number } | { name: 'identity'; id: string; from: Section }

const SECTIONS: Section[] = ['chat', 'tasks', 'identities', 'agents', 'settings']

// the mock's Shop task, opened by the task-detail scenario
const SHOP_TASK = 't-orders'

function initialRoute(): Route {
  // the shell can open a screen first with index.html#browsers (development)
  const h = window.location.hash.slice(1)
  // running browsers are part of Profiles now
  if (h === 'browsers') return { name: 'identities' }
  if (SECTIONS.includes(h as Section)) return { name: h as Section }
  const s: string = api.mock?.scenario ?? ''
  if (s.startsWith('identities')) return { name: 'identities' }
  if (s === 'signed-out') return { name: 'identities' }
  if (s.startsWith('browsers') || s === 'engine-down') return { name: 'identities' }
  if (s === 'identity' || s === 'identity-error') return { name: 'identity', id: 'i-work', from: 'identities' }
  if (s === 'identity-idle') return { name: 'identity', id: 'i-personal', from: 'identities' }
  if (s === 'agents') return { name: 'agents' }
  if (s.startsWith('settings')) return { name: 'settings' }
  if (s === 'update-required') return { name: 'tasks' }
  if (s === 'task-detail') return { name: 'tasks', taskId: SHOP_TASK }
  // the mock's Inbox task, stopped on a permission request
  if (s === 'task-permission') return { name: 'tasks', taskId: 't-inbox' }
  if (s.startsWith('task')) return { name: 'tasks' }
  // the conversation is the home screen
  return { name: 'chat' }
}

const SECTION_KEY: Record<Section, string> = {
  tasks: 'sidebar.nav.tasks',
  chat: 'sidebar.nav.chat',
  identities: 'sidebar.nav.identities',
  agents: 'sidebar.nav.agents',
  settings: 'sidebar.nav.settings',
}

export function App() {
  const { t, tn } = useI18n()
  const { account, snap, identities, browsers, toasts, dismiss } = useApp()
  const conv = useConversations()
  const sideProfiles = openProfiles(identities ?? [], browsers)
  const [route, setRouteState] = useState<Route>(initialRoute)
  const setRoute = (name: Section) => setRouteState({ name })
  const section: Section = route.name === 'identity' ? route.from : route.name
  const openIdentity = (id: string) => setRouteState({ name: 'identity', id, from: section })
  const [onboarded, setOnboarded] = useState<boolean | null>(null)
  // "Sign in" in the account area; the shell also brings the sheet up (snap.signIn) when a
  // browser is about to start while nobody is signed in
  const [signInAsked, setSignInAsked] = useState(false)
  const prompt = snap?.signIn ?? null
  // sticky: once up, the sheet stays while the prompt lasts (see showSignInSheet)
  const [sheetUp, setSheetUp] = useState(false)
  // closed by the person: stays closed until the shell reports the prompt gone
  const [closed, setClosed] = useState(false)
  const autoSheet = !closed && showSignInSheet({ prompt, person: snap?.signInPerson, handoff: snap?.handoff?.kind, shown: sheetUp })
  useEffect(() => setSheetUp(autoSheet), [autoSheet])
  useEffect(() => {
    if (!prompt) setClosed(false)
  }, [prompt])
  const signedOut = account?.state === 'out'
  const closeSignIn = useCallback(() => {
    setSignInAsked(false)
    setSheetUp(false)
    if (prompt) {
      setClosed(true)
      void api.signInDismiss()
    }
  }, [prompt])

  // the tray's "tasks need you" item
  useEffect(() => api.on('bw://navigate', ({ section, confirmRestart }) => setRouteState({ name: section, confirmRestart: confirmRestart ? Date.now() : undefined })), [])
  useEffect(() => {
    if (snap && onboarded === null) setOnboarded(snap.onboarded)
  }, [snap, onboarded])
  useEffect(() => {
    if (!signedOut) setSignInAsked(false)
  }, [signedOut])

  if (!account || !snap) {
    return (
      <div className="splash" role="status">
        <SplashMark />
        <span>{t('app.starting')}</span>
      </div>
    )
  }
  const overlays = (
    <>
      <Toasts items={toasts} dismiss={dismiss} />
      {(autoSheet || (signInAsked && signedOut)) && <SignInSheet reason={prompt} onClose={closeSignIn} />}
      <LinkConfirm />
    </>
  )
  if (onboarded === false) {
    return (
      <>
        <Onboarding onFinish={() => setOnboarded(true)} />
        {overlays}
      </>
    )
  }

  const running = browsers?.length ?? snap.sessions
  const nav: { id: Section; label: string; icon: React.ReactNode; count?: number; running?: number }[] = [
    { id: 'chat', label: t(SECTION_KEY.chat), icon: <MessageSquare />, count: (snap.handoff ? 1 + snap.queued : 0) + (snap.approvals ?? 0) },
    { id: 'tasks', label: t(SECTION_KEY.tasks), icon: <ListChecks /> },
    { id: 'identities', label: t(SECTION_KEY.identities), icon: <UserRound />, running },
    { id: 'agents', label: t(SECTION_KEY.agents), icon: <Plug /> },
  ]
  const email = account.state === 'in' ? account.account.user.email : null

  return (
    <div className="app">
      {/* i18n-ignore: the brand name */}
      <aside className="sidebar" aria-label="Burrowser">
        <div className="sidebar__top drag" data-tauri-drag-region>
          <Lockup />
        </div>
        <nav className="nav" aria-label={t('sidebar.main')}>
          {nav.map((n) => (
            <button
              key={n.id}
              className="nav__item"
              aria-current={section === n.id ? 'page' : undefined}
              onClick={() => setRoute(n.id)}
              title={n.label}
              aria-label={n.count ? tn('sidebar.nav.needYou', n.count, { label: n.label }) : n.running ? tn('sidebar.nav.running', n.running, { label: n.label }) : n.label}
            >
              {n.icon}
              <span>{n.label}</span>
              {n.count ? (
                <span className="bw-count bw-count--needs" aria-hidden="true">
                  {n.count}
                </span>
              ) : n.running ? (
                <span className="nav__running" aria-hidden="true">
                  {n.running}
                </span>
              ) : null}
            </button>
          ))}
        </nav>
        <SideProjects chatShown={route.name === 'chat'} onOpenChat={() => setRoute('chat')} />
        <div className="side-label">
          <span>{t('sidebar.openBrowsers')}</span>
        </div>
        <div className="side-ids">
          {sideProfiles.shown.length === 0 && <div className="side-empty">{t('sidebar.noneOpen')}</div>}
          {sideProfiles.shown.map((i) => (
            <button
              key={i.id}
              className="side-id"
              aria-current={route.name === 'identity' && route.id === i.id ? 'page' : undefined}
              onClick={() => openIdentity(i.id)}
              title={t('sidebar.profileTitle', { name: i.name, state: i.running || i.status === 'needs' || i.status === 'working' ? (i.status === 'needs' ? t('common.status.needs') : t('sidebar.browserRunning')) : statusText(i.status, t) })}
            >
              <span className="side-id__av">
                <Avatar name={i.name} tone={i.tone} size="xs" />
                {(i.running || i.status === 'needs' || i.status === 'working') && (
                  <span className={`live live--${i.status === 'needs' ? 'needs' : 'on'}`} role="img" aria-label={i.status === 'needs' ? t('sidebar.openNeeds') : t('sidebar.open')} />
                )}
              </span>
              <span className="grow" style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                {i.name}
              </span>
              <span className="side-id__state">
                {i.status === 'needs' ? t('common.status.needs') : i.status === 'working' && i.agent ? t('common.status.working') : i.status === 'stopped' ? <span className="dot dot--stopped" aria-label={t('common.status.stopped')} /> : ''}
              </span>
            </button>
          ))}
          {sideProfiles.more > 0 && (
            <button className="side-more" onClick={() => setRoute('identities')}>
              {tn('sidebar.moreOpen', sideProfiles.more)}
            </button>
          )}
        </div>
        <div className="sidebar__foot">
          <button className="nav__item" aria-current={section === 'settings' ? 'page' : undefined} onClick={() => setRoute('settings')} title={t(SECTION_KEY.settings)} aria-label={t(SECTION_KEY.settings)} style={{ width: '100%', marginBottom: 6 }}>
            <SettingsIcon />
            <span>{t(SECTION_KEY.settings)}</span>
          </button>
          {account.state === 'in' && email ? (
            <button className="me" onClick={() => setRoute('settings')} aria-label={t('sidebar.account', { email })}>
              <span className="me__badge" aria-hidden="true">
                {email.charAt(0).toUpperCase()}
              </span>
              <span className="me__text grow" style={{ minWidth: 0 }}>
                <span className="me__email" style={{ display: 'block' }} title={email}>
                  {email}
                </span>
                <span className="me__plan">{account.offline ? t('sidebar.offline') : t('sidebar.plan', { plan: account.account.plan.name })}</span>
              </span>
            </button>
          ) : (
            <div className="me me--out">
              <span className="me__text grow" style={{ minWidth: 0 }}>
                <span className="me__email" style={{ display: 'block' }}>
                  {t('sidebar.notSignedIn')}
                </span>
                <span className="me__plan">{t('sidebar.signInNeeded')}</span>
              </span>
              <button className="bw-btn bw-btn--secondary bw-btn--sm me__signin" onClick={() => setSignInAsked(true)} title={t('sidebar.signIn')}>
                <LogIn aria-hidden="true" />
                <span>{t('sidebar.signIn')}</span>
              </button>
            </div>
          )}
        </div>
      </aside>
      <main className="main">
        <UpdateBanner />
        {snap.engine === 'unavailable' && route.name !== 'settings' ? (
          <EngineDown reason={snap.engineError ?? t('app.reasonUnknown')} onSettings={() => setRoute('settings')} />
        ) : (
          <>
        {route.name === 'tasks' && (
          <Tasks openId={route.taskId} onOpen={(id) => setRouteState({ name: 'tasks', taskId: id })} onBack={() => setRoute('tasks')} onGoChat={() => setRoute('chat')} />
        )}
        {route.name === 'chat' && <Chat key={conv.active.id} onGoAgents={() => setRoute('agents')} />}
        {route.name === 'identities' && <Identities onOpenIdentity={openIdentity} />}
        {route.name === 'identity' && <IdentityDetail key={route.id} id={route.id} onBack={() => setRoute(route.from)} backLabel={t(SECTION_KEY[route.from])} />}
        {route.name === 'agents' && <Agents />}
        {route.name === 'settings' && (
          <Settings onGoAgents={() => setRoute('agents')} onSignIn={() => setSignInAsked(true)} confirmRestart={route.confirmRestart} />
        )}
          </>
        )}
      </main>
      {overlays}
    </div>
  )
}

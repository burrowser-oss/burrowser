import { osKey } from '../lib/os'
import { useCallback, useEffect, useState } from 'react'
import { Monitor, Moon, Sun } from 'lucide-react'
import { api, errorText } from '../bridge'
import { McpConfigBlock } from '../components/agents'
import { LANGS, LANGUAGE_NAMES, useI18n } from '../i18n'
import { formatList } from '../i18n/format'
import { useApp, type Theme } from '../store'
import { ServerDialog } from './SignIn'
import { EngineSection, engineSummary, type KernelState } from './SettingsEngine'
import { AboutSection } from './SettingsUpdates'

export function Settings({ onGoAgents, onSignIn, confirmRestart }: { onGoAgents: () => void; onSignIn: () => void; confirmRestart?: number }) {
  const { account, snap, theme, setTheme, agents, toast, engineDownload } = useApp()
  const { t, tn, lang } = useI18n()
  const [server, setServer] = useState(false)
  const [autostart, setAutostart] = useState<boolean | null>(null)
  const [signingOut, setSigningOut] = useState(false)
  const [kernel, setKernel] = useState<KernelState>(null)
  // keeps the last answer while asking again, so the section does not flash
  const checkKernel = useCallback(() => {
    api.kernelStatus().then(setKernel, () => setKernel('error'))
  }, [])
  useEffect(() => {
    api.autostartGet().then(setAutostart, () => setAutostart(false))
    checkKernel()
  }, [checkKernel])
  const { line: engineLine, pill: enginePill } = engineSummary(kernel, !!engineDownload && !engineDownload.error, t)
  const preview = snap?.engine === 'preview'
  const acct = account?.state === 'in' ? account : null
  const connected = agents?.filter((a) => a.connected).map((a) => a.name) ?? []

  const toggleAutostart = async () => {
    const next = !autostart
    setAutostart(next)
    try {
      setAutostart(await api.autostartSet(next))
    } catch (e) {
      setAutostart(!next)
      toast({ tone: 'error', title: t('settings.autostart.failed'), body: errorText(e) })
    }
  }

  const themes: { id: Theme; label: string; icon: React.ReactNode }[] = [
    { id: 'system', label: t('settings.theme.system'), icon: <Monitor size={15} /> },
    { id: 'light', label: t('settings.theme.light'), icon: <Sun size={15} /> },
    { id: 'dark', label: t('settings.theme.dark'), icon: <Moon size={15} /> },
  ]

  return (
    <div className="scroll">
      <div className="page">
        <div className="page__head">
          <h1 className="page__title">{t('settings.title')}</h1>
        </div>
        <div className="settings">
          <section aria-labelledby="s-account">
            <h2 className="section__title" id="s-account">
              {t('settings.account')}
            </h2>
            <div className="list">
              {!acct && (
                <div className="setting">
                  <div className="grow">
                    <div className="setting__label">{t('settings.account.notSignedIn')}</div>
                    <div className="setting__hint">{t('settings.account.notSignedInHint')}</div>
                  </div>
                  <button className="bw-btn bw-btn--primary bw-btn--sm" onClick={onSignIn}>
                    {t('settings.account.signIn')}
                  </button>
                </div>
              )}
              {acct && (
              <div className="setting">
                <span className="me__badge" aria-hidden="true">
                  {acct?.account.user.email.charAt(0).toUpperCase()}
                </span>
                <div className="grow">
                  <div className="setting__label">{acct?.account.user.email}</div>
                  <div className="setting__hint">
                    {tn(acct.offline ? 'settings.account.planOffline' : 'settings.account.plan', acct.account.plan.maxConcurrentBrowsers, { plan: acct.account.plan.name })}
                  </div>
                </div>
                <button
                  className="bw-btn bw-btn--secondary bw-btn--sm"
                  aria-busy={signingOut || undefined}
                  onClick={async () => {
                    setSigningOut(true)
                    await api.signOut().finally(() => setSigningOut(false))
                  }}
                >
                  {t('settings.account.signOut')}
                </button>
              </div>
              )}
              <div className="setting">
                <div className="grow">
                  <div className="setting__label">{t('signin.server.title')}</div>
                  <div className="setting__hint">{snap?.serverUrl}</div>
                </div>
                <button className="bw-btn bw-btn--ghost bw-btn--sm" onClick={() => setServer(true)}>
                  {t('signin.server.change')}
                </button>
              </div>
            </div>
          </section>

          <section aria-labelledby="s-agents">
            <h2 className="section__title" id="s-agents">
              {t('agents.title')}
            </h2>
            <div className="list">
              <div className="setting">
                <div className="grow">
                  <div className="setting__label">{!agents ? t('agents.looking') : connected.length ? t('settings.agents.connected', { names: formatList(connected, lang) }) : t('settings.agents.none')}</div>
                  <div className="setting__hint">{t('settings.agents.hint', { url: snap?.mcpUrl ?? '' })}</div>
                </div>
                <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={onGoAgents}>
                  {t('settings.agents.manage')}
                </button>
              </div>
              <div className="setting setting--top" style={{ display: 'block' }}>
                <div className="setting__label" style={{ marginBottom: 10 }}>
                  {t('agents.mcpConfig')}
                </div>
                <McpConfigBlock />
              </div>
            </div>
          </section>

          <EngineSection kernel={kernel} checkKernel={checkKernel} />

          <section aria-labelledby="s-look">
            <h2 className="section__title" id="s-look">
              {t('settings.appearance')}
            </h2>
            <div className="list">
              <div className="setting">
                <div className="grow">
                  <div className="setting__label">{t('settings.theme')}</div>
                  <div className="setting__hint">{t('settings.theme.hint')}</div>
                </div>
                <div className="bw-tabs" role="radiogroup" aria-label={t('settings.theme')}>
                  {themes.map((th) => (
                    <button key={th.id} role="radio" aria-checked={theme === th.id} className="bw-tab" onClick={() => setTheme(th.id)}>
                      {th.icon}
                      {th.label}
                    </button>
                  ))}
                </div>
              </div>
              <LanguagePicker onError={(title, e) => toast({ tone: 'error', title, body: errorText(e) })} />
              <div className="setting">
                <div className="grow">
                  <div className="setting__label" id="autostart-label">
                    {t('settings.autostart')}
                  </div>
                  <div className="setting__hint">{t(osKey('settings.autostart.hint'))}</div>
                </div>
                <button
                  className="bw-switch"
                  role="switch"
                  aria-checked={!!autostart}
                  aria-labelledby="autostart-label"
                  disabled={autostart === null}
                  onClick={toggleAutostart}
                />
                <span className="muted" style={{ minWidth: 24 }}>
                  {autostart ? t('common.on') : t('common.off')}
                </span>
              </div>
            </div>
          </section>

          <AboutSection engineLine={engineLine} enginePill={enginePill} preview={preview} confirmRestart={confirmRestart} />
        </div>
      </div>
      {server && snap && <ServerDialog current={snap.serverUrl} defaultUrl={snap.defaultServerUrl} onClose={() => setServer(false)} />}
    </div>
  )
}

/** The language row: "System" first, then each language by its own name. */
export function LanguagePicker({ onError }: { onError?: (title: string, e: unknown) => void }) {
  const { setting, t, setLanguage } = useI18n()
  const choose = (next: string) => {
    setLanguage(next).catch((e) => onError?.(t('settings.language.failed'), e))
  }
  return (
    <div className="setting">
      <div className="grow">
        <div className="setting__label" id="language-label">
          {t('settings.language.label')}
        </div>
        <div className="setting__hint">{t('settings.language.hint')}</div>
      </div>
      <select className="bw-input setting__select" aria-labelledby="language-label" value={setting} onChange={(e) => choose(e.target.value)}>
        <option value="system">{t('settings.language.system')}</option>
        {LANGS.map((l) => (
          <option key={l} value={l} lang={l}>
            {LANGUAGE_NAMES[l]}
          </option>
        ))}
      </select>
    </div>
  )
}

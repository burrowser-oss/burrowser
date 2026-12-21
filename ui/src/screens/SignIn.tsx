import { useEffect, useState } from 'react'
import { CircleAlert } from 'lucide-react'
import { api, errorText, isMock } from '../bridge'
import { Dialog } from '../components/ui'
import { useI18n } from '../i18n'
import { signInUrl } from '../lib/signin'
import { useApp } from '../store'

/** Why the sheet is up: an agent or the person is about to start a browser, or the person asked. */
export type SignInReason = 'agent' | 'person' | null

const LEAD: Record<'agent' | 'person' | 'manual', string> = {
  agent: 'signin.lead.agent',
  person: 'signin.lead.person',
  manual: 'signin.lead.manual',
}

/**
 * The sign-in sheet. It comes up when a browser is about to start while nobody is signed in
 * (whatever waits goes on once the person signs in), or from "Sign in" in the account area.
 * Closing it gives up: the waiting Open or agent call fails.
 */
export function SignInSheet({ reason, onClose }: { reason: SignInReason; onClose: () => void }) {
  const { snap } = useApp()
  const { t } = useI18n()
  const [key, setKey] = useState('')
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState<string | null>(null)
  const [editServer, setEditServer] = useState(false)
  const server = snap?.serverUrl || snap?.defaultServerUrl || ''

  useEffect(() => api.on('bw://signin-error', (e) => setErr(e.message)), [])
  useEffect(() => {
    if (isMock && api.mock?.scenario === 'signin-error') {
      setKey('bk_live_7a1c')
      setErr('Burrowser did not accept that key. Copy it again from your dashboard.')
    }
  }, [])

  const submit = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!key.trim()) {
      setErr(t('signin.error.empty'))
      return
    }
    setBusy(true)
    setErr(null)
    try {
      await api.signIn(key)
    } catch (x) {
      setErr(errorText(x))
    } finally {
      setBusy(false)
    }
  }

  // one dialog at a time: the server form takes the sheet's place, then gives it back
  if (editServer) return <ServerDialog current={server} defaultUrl={snap?.defaultServerUrl ?? ''} onClose={() => setEditServer(false)} />

  return (
    <Dialog label={t('signin.title')} onClose={onClose} size="sm">
      <div className="signin__card" style={{ width: '100%' }}>
        <div>
          <h2 className="signin__title">{t('signin.title')}</h2>
          <p className="signin__lead" style={{ marginTop: 8 }}>
            {t(LEAD[reason ?? 'manual'])}
          </p>
        </div>

        <div className="signin__web">
          <button className="bw-btn bw-btn--secondary" onClick={() => void api.openExternal(signInUrl(server, 'register'))}>
            {t('signin.createAccount')}
          </button>
          <button className="bw-btn bw-btn--secondary" onClick={() => void api.openExternal(signInUrl(server, 'login'))}>
            {t('signin.haveAccount')}
          </button>
        </div>
        <p className="bw-hint" style={{ marginTop: -4 }}>
          {t('signin.dashboardHint')}
        </p>

        <div className="or">{t('signin.orPaste')}</div>

        <form className="stack" style={{ gap: 12 }} onSubmit={submit} noValidate>
          <label className="bw-field">
            <span className="bw-label">{t('signin.apiKey')}</span>
            <input
              className="bw-input"
              type="password"
              autoComplete="off"
              spellCheck={false}
              placeholder="bk_live_…" // i18n-ignore
              value={key}
              data-autofocus
              aria-invalid={err ? 'true' : undefined}
              aria-describedby={err ? 'key-err' : 'key-hint'}
              onChange={(e) => setKey(e.target.value)}
            />
            {err ? (
              <span className="bw-field__error" id="key-err" role="alert">
                <CircleAlert size={14} />
                {err}
              </span>
            ) : (
              <span className="bw-hint" id="key-hint">
                {t('signin.apiKey.hint')}
              </span>
            )}
          </label>
          <button className="bw-btn bw-btn--primary full" type="submit" aria-busy={busy || undefined} disabled={busy}>
            {t('settings.account.signIn')}
          </button>
        </form>

        <div className="signin__foot" style={{ marginTop: 0 }}>
          <span>{t('signin.server', { server: server.replace(/^https?:\/\//, '') })}</span>
          <button className="link-btn" onClick={() => setEditServer(true)}>
            {t('signin.server.change')}
          </button>
          <button className="bw-btn bw-btn--ghost bw-btn--sm" style={{ marginLeft: 'auto' }} onClick={onClose}>
            {t('signin.notNow')}
          </button>
        </div>
      </div>
    </Dialog>
  )
}

export function ServerDialog({ current, defaultUrl, onClose }: { current: string; defaultUrl: string; onClose: () => void }) {
  const { t } = useI18n()
  const [url, setUrl] = useState(current)
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const save = async (e: React.FormEvent) => {
    e.preventDefault()
    setBusy(true)
    try {
      await api.setServer(url)
      onClose()
    } catch (x) {
      setErr(errorText(x))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog label={t('signin.server.title')} onClose={onClose} size="sm">
      <form onSubmit={save}>
        <h2 className="dialog__title">{t('signin.server.title')}</h2>
        <p className="dialog__text">{t('signin.server.text')}</p>
        <label className="bw-field" style={{ marginTop: 16 }}>
          <span className="bw-label">{t('signin.server.address')}</span>
          <input
            className="bw-input"
            data-autofocus
            value={url}
            aria-invalid={err ? 'true' : undefined}
            aria-describedby={err ? 'srv-err' : undefined}
            onChange={(e) => setUrl(e.target.value)}
          />
          {err && (
            <span className="bw-field__error" id="srv-err">
              <CircleAlert size={14} />
              {err}
            </span>
          )}
        </label>
        <div className="dialog__actions">
          {defaultUrl && (
            <button type="button" className="bw-btn bw-btn--ghost left" onClick={() => setUrl(defaultUrl)}>
              {t('signin.server.useDefault')}
            </button>
          )}
          <button type="button" className="bw-btn bw-btn--ghost" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button className="bw-btn bw-btn--primary" aria-busy={busy || undefined}>
            {t('common.save')}
          </button>
        </div>
      </form>
    </Dialog>
  )
}

import { CircleAlert, KeyRound } from 'lucide-react'
import type { ProxyScheme } from '../bridge'
import { DEFAULT_PORT, passwordState, type ProxyField, type ProxyForm, type ProxyMode } from '../lib/browsers'
import { useI18n } from '../i18n'
import { parseProxyPaste } from '../lib/proxyPaste'

/** The label of None is text (key proxy.mode.none); the others are protocol names. */
export const PROXY_MODES: { id: ProxyMode; label: string | null }[] = [
  { id: 'none', label: null },
  { id: 'http', label: 'HTTP' },
  { id: 'https', label: 'HTTPS' },
  { id: 'socks5', label: 'SOCKS5' },
]

/** None / HTTP / HTTPS / SOCKS5; picking a kind fills in its usual port when there is none. */
export function ProxyModeTabs({ form, labelledBy, onChange }: { form: ProxyForm; labelledBy: string; onChange: (p: Partial<ProxyForm>) => void }) {
  const { t } = useI18n()
  return (
    <div className="bw-tabs" role="radiogroup" aria-labelledby={labelledBy}>
      {PROXY_MODES.map((m) => (
        <button
          type="button"
          key={m.id}
          role="radio"
          aria-checked={form.mode === m.id}
          className="bw-tab"
          onClick={() => onChange({ mode: m.id, port: m.id !== 'none' && !form.port ? DEFAULT_PORT[m.id as ProxyScheme] : form.port })}
        >
          {m.label ?? t('proxy.mode.none')}
        </button>
      ))}
    </div>
  )
}

/**
 * Host, port, user name and password, with the keychain note. Pasting a whole proxy
 * (`socks5://user:pass@host:port` or `host:port:user:pass`) into the host field fills in every
 * field. `saved` is the stored proxy's password state (the profile page); a new profile has none.
 */
export function ProxyFields({
  idPrefix,
  form,
  errors,
  saved,
  onChange,
}: {
  idPrefix: string
  form: ProxyForm
  errors: Partial<Record<ProxyField, string>>
  saved?: { hasPassword: boolean; passwordUnreadable?: boolean } | null
  onChange: (p: Partial<ProxyForm>) => void
}) {
  const { t } = useI18n()
  if (form.mode === 'none') return null
  const pw = passwordState(saved, form)
  const keepsSaved = pw === 'saved' || pw === 'unreadable'
  const id = (f: string) => `${idPrefix}-${f}`
  const onPaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
    const p = parseProxyPaste(e.clipboardData.getData('text'))
    if (!p) return
    e.preventDefault()
    // the paste is the whole proxy: no password in it means none, not the saved one
    onChange({ ...p, clearPassword: !p.password })
  }
  const error = (f: ProxyField, eid: string) =>
    errors[f] && (
      <span className="bw-field__error" id={eid}>
        <CircleAlert size={14} />
        {errors[f]}
      </span>
    )
  return (
    <>
      <div className="proxy__grid">
        <div className="bw-field proxy__host">
          <label className="bw-label" htmlFor={id('host')}>
            {t('proxy.host')}
          </label>
          <input
            id={id('host')}
            className="bw-input"
            value={form.host}
            placeholder="proxy.example.com" // i18n-ignore
            autoComplete="off"
            spellCheck={false}
            aria-invalid={errors.host ? 'true' : undefined}
            aria-describedby={errors.host ? id('host-err') : id('host-hint')}
            onChange={(e) => onChange({ host: e.target.value })}
            onPaste={onPaste}
          />
          {errors.host ? (
            error('host', id('host-err'))
          ) : (
            <span className="bw-hint" id={id('host-hint')}>
              {t('proxy.host.hint')}
            </span>
          )}
        </div>
        <label className="bw-field">
          <span className="bw-label">{t('proxy.port')}</span>
          <input
            className="bw-input tnum"
            value={form.port}
            inputMode="numeric"
            placeholder={DEFAULT_PORT[form.mode]}
            aria-invalid={errors.port ? 'true' : undefined}
            aria-describedby={errors.port ? id('port-err') : undefined}
            onChange={(e) => onChange({ port: e.target.value })}
          />
          {error('port', id('port-err'))}
        </label>
        <label className="bw-field">
          <span className="bw-label">{t('proxy.username')}</span>
          <input
            className="bw-input"
            value={form.username}
            placeholder={t('proxy.optional')}
            autoComplete="off"
            spellCheck={false}
            aria-invalid={errors.username ? 'true' : undefined}
            aria-describedby={errors.username ? id('user-err') : undefined}
            onChange={(e) => onChange({ username: e.target.value })}
          />
          {error('username', id('user-err'))}
        </label>
        <div className="bw-field">
          <label className="bw-label" htmlFor={id('password')}>
            {t('proxy.password')}
          </label>
          <div className="proxy__password">
            <input
              id={id('password')}
              className="bw-input"
              type="password"
              value={form.password}
              placeholder={
                pw === 'saved'
                  ? t('proxy.password.saved')
                  : pw === 'unreadable'
                    ? t('proxy.password.unreadablePlaceholder')
                    : pw === 'removed'
                      ? t('proxy.password.removed')
                      : t('proxy.optional')
              }
              autoComplete="new-password"
              aria-invalid={errors.password ? 'true' : undefined}
              aria-describedby={errors.password || pw === 'unreadable' ? id('password-err') : undefined}
              onChange={(e) => onChange({ password: e.target.value, clearPassword: false })}
            />
            {keepsSaved && (
              <button type="button" className="bw-btn bw-btn--ghost bw-btn--sm" onClick={() => onChange({ clearPassword: true })}>
                {t('common.remove')}
              </button>
            )}
          </div>
          {pw === 'unreadable' && !errors.password && (
            <span className="bw-field__error" id={id('password-err')}>
              <CircleAlert size={14} />
              {t('proxy.password.unreadable')}
            </span>
          )}
          {error('password', id('password-err'))}
        </div>
      </div>
      <p className="proxy__keychain">
        <KeyRound size={14} aria-hidden="true" />
        {t('proxy.keychain')}
      </p>
    </>
  )
}

import { useState } from 'react'
import { RotateCw, Settings as SettingsIcon } from 'lucide-react'
import { api, errorText } from '../bridge'
import { SleepingBurrow } from '../components/brand'
import { useI18n } from '../i18n'

/** Shown instead of a screen when the browser engine did not start. Nothing here is simulated. */
export function EngineDown({ reason, onSettings }: { reason: string; onSettings: () => void }) {
  const { t } = useI18n()
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState<string | null>(null)
  const retry = async () => {
    setBusy(true)
    setErr(null)
    try {
      // the shell restarts Burrowser, which tries the engine again
      await api.engineRetry()
    } catch (x) {
      setErr(errorText(x))
      setBusy(false)
    }
  }
  return (
    <div className="scroll">
      <div className="page">
      <div className="bw-empty" role="alert">
        <SleepingBurrow className="bw-empty__art" />
        <div className="bw-empty__title">{t('engineDown.title')}</div>
        <p className="bw-empty__text">
          {t('engineDown.text', { reason: reason.charAt(0).toUpperCase() + reason.slice(1) })}
        </p>
        <div className="engine-down__actions">
          <button className="bw-btn bw-btn--primary" onClick={() => void retry()} disabled={busy} aria-busy={busy || undefined}>
            <RotateCw />
            {busy ? t('engineDown.restarting') : t('engineDown.retry')}
          </button>
          <button className="bw-btn bw-btn--secondary" onClick={onSettings}>
            <SettingsIcon />
            {t('sidebar.nav.settings')}
          </button>
        </div>
        {err && <p className="bw-field__error">{err}</p>}
      </div>
      </div>
    </div>
  )
}

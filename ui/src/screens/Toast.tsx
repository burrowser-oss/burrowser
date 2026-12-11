import { useEffect, useState } from 'react'
import { Lock } from 'lucide-react'
import { api, type AppSnapshot } from '../bridge'
import { Avatar } from '../components/ui'
import { useI18n } from '../i18n'
import { Mascot } from '../components/mascot'

/** Content of the frameless handoff toast window (src-tauri/src/toast.rs). */
export function HandoffToast() {
  const { t, tn } = useI18n()
  const [snap, setSnap] = useState<AppSnapshot | null>(null)
  useEffect(() => {
    api.appState().then(setSnap, () => {})
    return api.on('bw://state', setSnap)
  }, [])
  const h = snap?.handoff
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && void api.toastLater()
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [])
  if (!h) return null
  return (
    <section className="hcard" role="alertdialog" aria-labelledby="t-title" aria-describedby="t-body">
      <Mascot state="needs" className="hcard__mascot" />
      <div style={{ minWidth: 0, paddingRight: 20 }}>
        <div className="hcard__title" id="t-title">
          {h.notifyTitle}
        </div>
        <p className="hcard__body" id="t-body">
          {h.notifyBody}
        </p>
        {h.kind !== 'signin' && (
        <div className="hcard__meta">
          {h.identity && (
            <span className="row" style={{ gap: 6 }}>
              <Avatar name={h.identity} tone={0} size="xs" />
              {h.identity}
            </span>
          )}
          {h.host && (
            <span className="site-chip">
              <Lock />
              {h.host}
            </span>
          )}
          {snap && snap.queued > 0 && <span className="queue-chip">{tn('handoff.moreWaiting', snap.queued)}</span>}
        </div>
        )}
      </div>
      <div className="hcard__actions">
        <button className="bw-btn bw-btn--glow" onClick={() => void api.handoffOpen()}>
          {h.primary}
        </button>
        <button className="bw-btn bw-btn--ghost" onClick={() => void api.toastLater()}>
          {t('toast.later')}
        </button>
      </div>
    </section>
  )
}

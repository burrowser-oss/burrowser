import { useEffect } from 'react'
import { RefreshCw } from 'lucide-react'
import { api, errorText } from '../bridge'
import { useUpdateActions } from '../components/appUpdate'
import { ProgressBar } from '../components/engine'
import { actionLabel, pct, updateAction, updateHint, updateLine, updatePill } from '../lib/appUpdate'
import { useI18n } from '../i18n'
import { useApp } from '../store'

/** Settings "About and updates": the version, Burrowser's own update, the engine line and the license. */
export function AboutSection({
  engineLine,
  enginePill,
  preview,
  confirmRestart,
}: {
  engineLine: string
  enginePill: { cls: string; text: string } | null
  preview: boolean
  /** The tray's Restart to update found something that would be interrupted: ask here (a new value asks again). */
  confirmRestart?: number
}) {
  const { snap, appUpdate, setAppUpdate, toast } = useApp()
  const { t, lang } = useI18n()
  const { run, busy, dialog, askRestart } = useUpdateActions()
  useEffect(() => {
    if (confirmRestart) askRestart()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [confirmRestart])

  const v = appUpdate
  const off = v?.status.state === 'off'
  const action = v ? updateAction(v) : null
  const pill = v ? updatePill(v, t) : null
  const s = v?.status
  const checking = busy === 'check' || s?.state === 'checking'
  const downloading = s?.state === 'downloading'
  // the link sits inside the sentence, so the sentence is cut at its place
  const [licenseBefore, licenseAfter = ''] = t('updates.license.text', { link: '{link}' }).split('{link}')

  const toggleAuto = async () => {
    if (!v) return
    const next = !v.autoDownload
    setAppUpdate({ ...v, autoDownload: next })
    try {
      setAppUpdate(await api.appUpdateSetAuto(next))
    } catch (e) {
      setAppUpdate({ ...v, autoDownload: !next })
      toast({ tone: 'error', title: t('updates.auto.failed'), body: errorText(e) })
    }
  }

  return (
    <section aria-labelledby="s-about">
      <h2 className="section__title" id="s-about">
        {t('updates.title')}
      </h2>
      <div className="list">
        <div className="setting setting--top">
          <div className="grow">
            <div className="row" style={{ gap: 10 }}>
              <span className="setting__label">{t('updates.version', { version: v?.currentVersion ?? snap?.version ?? '' })}</span>
            </div>
            {v && (
              <>
                <div className="row" style={{ gap: 8, marginTop: 4 }} aria-live="polite">
                  <span>{updateLine(v, t)}</span>
                  {pill && <span className={pill.cls}>{pill.text}</span>}
                </div>
                <div className="setting__hint">{updateHint(v, Date.now(), t, lang)}</div>
                {s?.state === 'downloading' && (
                  <div style={{ marginTop: 10 }}>
                    <ProgressBar value={pct(s)} label={t('updates.line.downloading', { version: s.version })} />
                  </div>
                )}
              </>
            )}
          </div>
          {v && !off && (
            <div className="row" style={{ gap: 8 }}>
              {action === 'restart' || action === 'page' || (action === 'download' && !downloading) ? (
                <button className="bw-btn bw-btn--primary bw-btn--sm" onClick={() => void run(action)} disabled={busy !== null} aria-busy={busy === action || undefined}>
                  {actionLabel(action, t)}
                </button>
              ) : null}
              <button
                className="bw-btn bw-btn--secondary bw-btn--sm"
                onClick={() => void run('check')}
                disabled={busy !== null || checking || downloading}
                aria-busy={checking || undefined}
                title={downloading ? t('engine.downloadRunning') : undefined}
              >
                <RefreshCw />
                {t('updates.check')}
              </button>
            </div>
          )}
        </div>
        {v && !off && v.installKind === 'self' && (
          <div className="setting">
            <div className="grow">
              <div className="setting__label" id="app-auto-label">
                {t('updates.auto')}
              </div>
              <div className="setting__hint">
                {v.autoDownload ? t('updates.auto.on') : t('updates.auto.off')}
              </div>
            </div>
            <button className="bw-switch" role="switch" aria-checked={v.autoDownload} aria-labelledby="app-auto-label" onClick={toggleAuto} />
            <span className="muted" style={{ minWidth: 24 }}>
              {v.autoDownload ? t('common.on') : t('common.off')}
            </span>
          </div>
        )}
        <div className="setting">
          <dl className="kv grow">
            <dt>{t('updates.engine')}</dt>
            <dd className="row">
              {enginePill && <span className={enginePill.cls}>{enginePill.text}</span>}
              <span className="muted">
                {preview ? t('updates.enginePreview', { line: engineLine }) : engineLine}
              </span>
            </dd>
            <dt>{t('updates.license')}</dt>
            <dd>
              {licenseBefore}
              <button className="link-btn" onClick={() => void api.openExternal('https://www.apache.org/licenses/LICENSE-2.0')}>
                {t('updates.license.read')}
              </button>
              {licenseAfter}
            </dd>
          </dl>
        </div>
      </div>
      {dialog}
    </section>
  )
}

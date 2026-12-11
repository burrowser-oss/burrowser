import { useState } from 'react'
import { api, errorText, type CmdError } from '../bridge'
import { actionLabel, pct, requiredBanner, type UpdateAction } from '../lib/appUpdate'
import { useI18n } from '../i18n'
import { useApp } from '../store'
import { Dialog } from './ui'

/** The update actions with the question Burrowser asks before a restart would close browsers. */
export function useUpdateActions() {
  const { appUpdate, setAppUpdate, toast } = useApp()
  const { t } = useI18n()
  const [busy, setBusy] = useState<UpdateAction | 'check' | null>(null)
  const [confirm, setConfirm] = useState<string | null>(null)

  const restart = async (confirmed: boolean) => {
    setBusy('restart')
    try {
      await api.appUpdateRestart(confirmed)
      setConfirm(null)
    } catch (e) {
      if ((e as CmdError)?.code === 'confirm_restart') setConfirm(errorText(e))
      else toast({ tone: 'error', title: t('updates.restartFailed'), body: errorText(e) })
    } finally {
      setBusy(null)
    }
  }

  const run = async (a: UpdateAction | 'check') => {
    if (a === 'restart') return restart(false)
    if (a === 'page') {
      if (appUpdate) void api.openExternal(appUpdate.downloadUrl)
      return
    }
    setBusy(a)
    try {
      setAppUpdate(a === 'check' ? await api.appUpdateCheck() : await api.appUpdateDownload())
    } catch (e) {
      toast({ tone: 'error', title: a === 'check' ? t('updates.line.checkFailed') : t('updates.line.downloadFailed'), body: errorText(e) })
    } finally {
      setBusy(null)
    }
  }

  const dialog = confirm && (
    <Dialog label={t('updates.action.restart')} onClose={() => setConfirm(null)} size="sm">
      <h2 className="dialog__title">{t('updates.restart.title')}</h2>
      <p className="dialog__text">{confirm}</p>
      <div className="dialog__actions">
        <button className="bw-btn bw-btn--ghost" onClick={() => setConfirm(null)} data-autofocus>
          {t('updates.notNow')}
        </button>
        <button className="bw-btn bw-btn--primary" aria-busy={busy === 'restart' || undefined} disabled={busy !== null} onClick={() => void restart(true)}>
          {t('updates.restart.now')}
        </button>
      </div>
    </Dialog>
  )

  return { run, busy, dialog, askRestart: () => void restart(false) }
}

/** Over every screen while this version is below the server's minimum; Not now hides it until the next start. */
export function UpdateBanner() {
  const { appUpdate } = useApp()
  const { t } = useI18n()
  const [dismissed, setDismissed] = useState(false)
  const { run, busy, dialog } = useUpdateActions()
  const b = requiredBanner(appUpdate, dismissed, t)
  if (!b || !appUpdate) return dialog || null
  const s = appUpdate.status
  const downloading = s.state === 'downloading' ? pct(s) : undefined
  return (
    <div className="update-banner" role="alert">
      <div className="grow">
        <div className="update-banner__title">{b.title}</div>
        <div className="update-banner__body">{b.body}</div>
      </div>
      <div className="update-banner__actions">
        <button className="bw-btn bw-btn--ghost bw-btn--sm" onClick={() => setDismissed(true)}>
          {t('updates.notNow')}
        </button>
        {downloading !== undefined ? (
          <span className="muted tnum" aria-live="polite">
            {downloading === null ? t('updates.pill.downloading') : t('updates.downloadingPercent', { percent: downloading })}
          </span>
        ) : b.action ? (
          <button className="bw-btn bw-btn--primary bw-btn--sm" aria-busy={busy === b.action || undefined} disabled={busy !== null} onClick={() => void run(b.action!)}>
            {actionLabel(b.action, t)}
          </button>
        ) : (
          <button className="bw-btn bw-btn--primary bw-btn--sm" aria-busy={busy === 'check' || undefined} disabled={busy !== null} onClick={() => void run('check')}>
            {t('updates.check')}
          </button>
        )}
      </div>
      {dialog}
    </div>
  )
}

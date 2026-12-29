import { useState } from 'react'
import { api, errorText } from '../bridge'
import { useI18n } from '../i18n'
import { exportFileName } from '../lib/sync'
import { useApp } from '../store'
import { Dialog } from './ui'

/** The "Export" section of a profile: a warning about what the file holds, then where to save it. */
export function ProfileExport({ id, name, running }: { id: string; name: string; running: boolean }) {
  const { toast } = useApp()
  const { t } = useI18n()
  const [asking, setAsking] = useState(false)
  const [busy, setBusy] = useState(false)
  const save = async () => {
    setBusy(true)
    try {
      const path = await api.pickSavePath(exportFileName(name))
      if (!path) return
      await api.identityExport(id, path)
      toast({ tone: 'success', title: t('profile.export.done', { name }) })
      setAsking(false)
    } catch (e) {
      toast({ tone: 'error', title: t('profile.export.failed', { name }), body: errorText(e) })
    } finally {
      setBusy(false)
    }
  }
  return (
    <section aria-labelledby="s-export">
      <h2 className="section__title" id="s-export">
        {t('profile.export.title')}
      </h2>
      <div className="list">
        <div className="setting">
          <div className="grow">
            <div className="setting__label">{t('profile.export.label', { name })}</div>
            <div className="setting__hint">{running ? t('profile.export.closeFirst') : t('profile.export.hint')}</div>
          </div>
          <button className="bw-btn bw-btn--secondary bw-btn--sm" disabled={running} onClick={() => setAsking(true)}>
            {t('profile.export.action')}
          </button>
        </div>
      </div>
      {asking && (
        <Dialog label={t('profile.export.confirm', { name })} onClose={() => setAsking(false)} size="sm">
          <h2 className="dialog__title">{t('profile.export.confirm', { name })}</h2>
          <p className="dialog__text">{t('profile.export.text', { name })}</p>
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setAsking(false)}>
              {t('common.cancel')}
            </button>
            <button className="bw-btn bw-btn--primary" onClick={() => void save()} disabled={busy} aria-busy={busy || undefined} data-autofocus>
              {t('profile.export.choose')}
            </button>
          </div>
        </Dialog>
      )}
    </section>
  )
}

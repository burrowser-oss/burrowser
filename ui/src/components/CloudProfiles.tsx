import { useCallback, useEffect, useState } from 'react'
import { api, errorText, type CloudProfile } from '../bridge'
import { useI18n } from '../i18n'
import { relativeTime } from '../i18n/format'
import { formatBytes } from '../lib/browsers'
import { notHere } from '../lib/sync'
import { useApp } from '../store'
import { Dialog } from './ui'

/** Synced profiles this computer does not have. Shows nothing when there are none, or when the
 *  cloud cannot be asked (signed out, offline). */
export function CloudProfiles() {
  const { account, identities, setIdentities, toast } = useApp()
  const { lang, t } = useI18n()
  const [list, setList] = useState<CloudProfile[]>([])
  const [busy, setBusy] = useState<string | null>(null)
  const [removing, setRemoving] = useState<CloudProfile | null>(null)
  const count = identities?.length

  const load = useCallback(() => {
    if (account?.state !== 'in') return setList([])
    api.cloudProfiles().then((l) => setList(notHere(l)), () => setList([]))
  }, [account?.state])
  // a profile deleted or added here moves in or out of this list
  useEffect(load, [load, count])

  const act = async (p: CloudProfile, f: () => Promise<void>, done: string, failed: string) => {
    setBusy(p.syncId)
    try {
      await f()
      toast({ tone: 'success', title: done })
    } catch (e) {
      toast({ tone: 'error', title: failed, body: errorText(e) })
    } finally {
      setBusy(null)
      load()
    }
  }

  if (list.length === 0) return null
  return (
    <section aria-labelledby="cloud-title" style={{ marginTop: 32 }}>
      <h2 className="section__title" id="cloud-title">
        {t('cloud.title')}
      </h2>
      <p className="muted" style={{ marginBottom: 12 }}>
        {t('cloud.lead')}
      </p>
      <div className="list">
        {list.map((p) => (
          <div className="list__row" key={p.syncId}>
            <div className="grow">
              <div className="list__name">{p.name}</div>
              <div className="list__meta">
                {p.size && p.uploadedAt ? t('cloud.meta', { size: formatBytes(p.size, t), when: relativeTime(Date.parse(p.uploadedAt), lang, { t }) }) : t('cloud.empty')}
              </div>
            </div>
            <button className="bw-btn bw-btn--ghost bw-btn--sm" disabled={busy !== null} onClick={() => setRemoving(p)}>
              {t('cloud.remove')}
            </button>
            <button
              className="bw-btn bw-btn--secondary bw-btn--sm"
              disabled={busy !== null || !p.size}
              aria-busy={busy === p.syncId || undefined}
              onClick={() => void act(p, async () => setIdentities(await api.cloudAdd(p.syncId)), t('cloud.add.done', { name: p.name }), t('cloud.add.failed', { name: p.name }))}
            >
              {t('cloud.add')}
            </button>
          </div>
        ))}
      </div>
      {removing && (
        <Dialog label={t('cloud.remove.title', { name: removing.name })} onClose={() => setRemoving(null)} size="sm">
          <h2 className="dialog__title">{t('cloud.remove.title', { name: removing.name })}</h2>
          <p className="dialog__text">{t('cloud.remove.text')}</p>
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setRemoving(null)} data-autofocus>
              {t('common.keepIt')}
            </button>
            <button
              className="bw-btn bw-btn--danger"
              onClick={() => {
                setRemoving(null)
                void act(removing, () => api.cloudRemove(removing.syncId), t('cloud.remove.done', { name: removing.name }), t('cloud.remove.failed', { name: removing.name }))
              }}
            >
              {t('cloud.remove')}
            </button>
          </div>
        </Dialog>
      )}
    </section>
  )
}

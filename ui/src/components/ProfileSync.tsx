import { useCallback, useEffect, useState } from 'react'
import { CircleAlert, Cloud, CloudAlert, CloudCheck, CloudOff, CloudUpload } from 'lucide-react'
import { api, errorText, type SyncChoice, type SyncState, type SyncStatus } from '../bridge'
import { useI18n } from '../i18n'
import { syncLine } from '../lib/sync'
import { useApp } from '../store'
import { Dialog } from './ui'

/** The "Cloud sync" section of a profile. */
export function ProfileSync({ id, name, running, onReplaced }: { id: string; name: string; running: boolean; onReplaced: () => void }) {
  const { snap, toast } = useApp()
  const { t } = useI18n()
  const [status, setStatus] = useState<SyncStatus | null>(null)
  const [busy, setBusy] = useState(false)
  const [stopping, setStopping] = useState(false)

  const load = useCallback(() => void api.syncStatus(id).then(setStatus, () => {}), [id])
  useEffect(() => {
    load()
    return api.on('bw://sync', (e) => {
      if (e.id === id) load()
    })
  }, [id, load])

  const act = async (f: () => Promise<SyncStatus>, failed: string, done?: string) => {
    setBusy(true)
    try {
      setStatus(await f())
      if (done) toast({ tone: 'success', title: done })
      // the profile may now be the other computer's copy
      onReplaced()
      return true
    } catch (e) {
      toast({ tone: 'error', title: failed, body: errorText(e) })
      load()
      return false
    } finally {
      setBusy(false)
    }
  }

  if (!status) return null
  return (
    <section aria-labelledby="s-sync">
      <h2 className="section__title" id="s-sync">
        {t('profile.sync.title')}
      </h2>
      <SyncPanel
        name={name}
        status={status}
        running={running}
        busy={busy}
        onToggle={() => (status.state === 'off' ? void act(() => api.syncEnable(id), t('profile.sync.on.failed'), t('profile.sync.on.done', { name })) : setStopping(true))}
        onNow={() => void act(() => api.syncNow(id), t('profile.sync.failed', { name }))}
        onResolve={(keep) => void act(() => api.syncResolve(id, keep), t('profile.sync.failed', { name }), t('profile.sync.on.done', { name }))}
        onPlans={() => void api.openExternal(`${snap?.serverUrl ?? 'https://burrowser.com'}/pricing`)}
      />
      {stopping && (
        <Dialog label={t('profile.sync.stop.title', { name })} onClose={() => setStopping(false)} size="sm">
          <h2 className="dialog__title">{t('profile.sync.stop.title', { name })}</h2>
          <p className="dialog__text">{t('profile.sync.stop.text', { name })}</p>
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setStopping(false)} data-autofocus>
              {t('profile.sync.stop.keep')}
            </button>
            <button
              className="bw-btn bw-btn--danger"
              aria-busy={busy || undefined}
              disabled={busy}
              onClick={async () => {
                await act(() => api.syncDisable(id), t('profile.sync.stop.failed'), t('profile.sync.stop.done', { name }))
                setStopping(false)
              }}
            >
              {t('profile.sync.stop')}
            </button>
          </div>
        </Dialog>
      )}
    </section>
  )
}

export function SyncPanel(p: {
  name: string
  status: SyncStatus
  running: boolean
  busy: boolean
  onToggle: () => void
  onNow: () => void
  onResolve: (keep: SyncChoice) => void
  onPlans: () => void
}) {
  const { lang, t } = useI18n()
  const { status: s, running, busy } = p
  const on = s.state !== 'off'
  const working = busy || s.state === 'syncing'
  return (
    <div className="list">
      <div className="setting">
        <div className="grow">
          <div className="setting__label" id="sync-label">
            {t('profile.sync.label', { name: p.name })}
          </div>
          <div className="setting__hint" role="status">
            {working ? t('profile.sync.syncing') : syncLine(s, running, lang, t)}
          </div>
          {s.problem && !working && (
            <div className="bw-field__error" style={{ marginTop: 6 }}>
              <CircleAlert size={14} />
              <span>
                {s.problem.message}{' '}
                {(s.problem.code === 'sync_plan_required' || s.problem.code === 'sync_limit_reached') && (
                  <button className="link-btn" onClick={p.onPlans}>
                    {t('profile.sync.plans')}
                  </button>
                )}
              </span>
            </div>
          )}
        </div>
        {(s.state === 'pending' || s.state === 'synced') && !running && (
          <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={p.onNow} disabled={working} aria-busy={working || undefined}>
            {t('profile.sync.now')}
          </button>
        )}
        <button className="bw-switch" role="switch" aria-checked={on} aria-labelledby="sync-label" disabled={working || (!on && running)} onClick={p.onToggle} />
      </div>
      {s.state === 'conflict' && (
        <div className="setting">
          <div className="grow">
            <div className="setting__label">{t('profile.sync.conflict', { name: p.name })}</div>
            <div className="setting__hint">{t('profile.sync.conflict.text')}</div>
            <div className="row" style={{ gap: 8, flexWrap: 'wrap', marginTop: 12 }}>
              <button className="bw-btn bw-btn--secondary bw-btn--sm" disabled={working || running} onClick={() => p.onResolve('cloud')}>
                {t('profile.sync.conflict.cloud')}
              </button>
              <button className="bw-btn bw-btn--secondary bw-btn--sm" disabled={working || running} onClick={() => p.onResolve('thisComputer')}>
                {t('profile.sync.conflict.here')}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}

const BADGE = {
  off: [CloudOff, 'profiles.sync.off'],
  synced: [CloudCheck, 'profiles.sync.synced'],
  pending: [CloudUpload, 'profiles.sync.pending'],
  syncing: [Cloud, 'profile.sync.syncing'],
  conflict: [CloudAlert, 'profiles.sync.conflict'],
} as const

/** Whether a profile has a cloud copy, in the list of profiles. */
export function SyncBadge({ state = 'off' }: { state?: SyncState }) {
  const { t } = useI18n()
  const [Icon, key] = BADGE[state]
  return (
    <span className={`sync-badge sync-badge--${state}`} title={t('profile.sync.title')}>
      <Icon aria-hidden="true" />
      {t(key)}
    </span>
  )
}

/** In the delete dialog of a synced profile. Off unless asked for: other computers may use the copy. */
export function DeleteCloudCopy({ on, onChange }: { on: boolean; onChange: (on: boolean) => void }) {
  const { t } = useI18n()
  return (
    <div className="setting" style={{ marginTop: 16 }}>
      <div>
        <div className="setting__name" id="delete-cloud-label">
          {t('profile.delete.cloud')}
        </div>
        <div className="setting__hint" id="delete-cloud-hint">
          {t(on ? 'profile.delete.cloud.on' : 'profile.delete.cloud.off')}
        </div>
      </div>
      <button type="button" className="bw-switch" role="switch" aria-checked={on} aria-labelledby="delete-cloud-label" aria-describedby="delete-cloud-hint" onClick={() => onChange(!on)} />
    </div>
  )
}

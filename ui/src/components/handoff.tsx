import { Lock } from 'lucide-react'
import { api, type HandoffView } from '../bridge'
import { useI18n } from '../i18n'
import { Mascot } from './mascot'
import { Avatar, Dialog } from './ui'
import type { T } from '../i18n/core'

/** "Work profile, asked by Codex", or only who asked when the profile is not known. */
export function whoLine(h: HandoffView, t: T): string {
  return h.identity ? t('handoff.who', { identity: h.identity, agent: h.agent }) : t('handoff.whoNoIdentity', { agent: h.agent })
}

/** The moment the browser peeks out: banner at the top of the conversation. */
export function HandoffBanner({ h, queued, onDetails }: { h: HandoffView; queued: number; onDetails: () => void }) {
  const { t, tn } = useI18n()
  return (
    <section className="handoff-banner" role="region" aria-live="assertive" aria-label={t('handoff.banner.label')}>
      <Mascot state="needs" className="handoff-banner__mascot" />
      <div className="handoff-banner__body" style={{ minWidth: 0 }}>
        <button className="link-btn handoff-banner__title" style={{ color: 'inherit', textDecoration: 'none', textAlign: 'left' }} onClick={onDetails}>
          {h.title}
        </button>
        <div className="handoff-banner__who">
          {h.kind === 'signin' ? (
            <span>{h.text}</span>
          ) : (
            <>
              <span>{whoLine(h, t)}</span>
              {h.host && (
                <span className="site-chip">
                  <Lock />
                  {h.host}
                </span>
              )}
            </>
          )}
          {queued > 0 && <span className="queue-chip">{tn('handoff.moreWaiting', queued)}</span>}
        </div>
      </div>
      <div className="handoff-banner__actions">
        {h.opened ? (
          <>
            <span className="handoff-banner__open">{t('handoff.windowOpen')}</span>
            <button className="bw-btn bw-btn--primary" onClick={() => void api.handoffDone()}>
              {t('handoff.handBack')}
            </button>
          </>
        ) : (
          <button className="bw-btn bw-btn--glow" onClick={() => void api.handoffOpen()}>
            {h.primary}
          </button>
        )}
      </div>
    </section>
  )
}

/** The full handoff card (the "handoff moment" in design/components.md), same in both themes. */
export function HandoffDialog({ h, onClose }: { h: HandoffView; onClose: () => void }) {
  const { t } = useI18n()
  return (
    <Dialog label={h.title} onClose={onClose} plain>
      <div className="bw-handoff" style={{ margin: '0 auto' }}>
        <Mascot state="needs" className="bw-handoff__mascot" />
        {h.kind !== 'signin' && (
          <div className="bw-handoff__who">
            {h.identity && <Avatar name={h.identity} tone={0} size="sm" />}
            {whoLine(h, t)}
          </div>
        )}
        <h2 className="bw-handoff__title">{h.title}</h2>
        <p className="bw-handoff__text">{h.text}</p>
        {h.kind !== 'signin' && h.host && (
          <div className="bw-handoff__site">
            <Lock size={14} />
            {h.host}
          </div>
        )}
        <div className="bw-handoff__actions">
          {h.opened ? (
            <button
              className="bw-btn bw-btn--primary bw-btn--lg"
              data-autofocus
              onClick={() => {
                void api.handoffDone()
                onClose()
              }}
            >
              {t('handoff.handBack')}
            </button>
          ) : (
            <button
              className="bw-btn bw-btn--glow bw-btn--lg"
              data-autofocus
              onClick={() => {
                void api.handoffOpen()
                onClose()
              }}
            >
              {h.primary}
            </button>
          )}
          <button className="bw-btn bw-btn--ghost" onClick={onClose}>
            {t('handoff.notNow')}
          </button>
        </div>
      </div>
    </Dialog>
  )
}

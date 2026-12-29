import { useCallback, useEffect, useRef, useState } from 'react'
import { AppWindow, CircleAlert, EyeOff, Undo2, X } from 'lucide-react'
import { api, errorText, isSignInCancel, type BrowserView, type HandoffView } from '../bridge'
import { Avatar, Dialog } from '../components/ui'
import { agentIsUsing, browserPill, changedSessions, closingAgent, pageLine, startPolling, thumbKey, usingLine } from '../lib/browsers'
import { useI18n } from '../i18n'
import { relativeTime } from '../i18n/format'
import { useApp } from '../store'

type Thumb = { src?: string; blank?: boolean; failed?: boolean }

/** True while the app window is visible and focused. */
function isActive(): boolean {
  return document.visibilityState === 'visible' && document.hasFocus()
}

/**
 * Thumbnails are fetched only while the window is visible and focused: new or changed pages
 * right away, every browser again every 3 s, and all of them when the window comes back into
 * focus. Leaving the screen stops everything.
 */
function useThumbnails(browsers: BrowserView[] | null): Record<string, Thumb> {
  const [thumbs, setThumbs] = useState<Record<string, Thumb>>({})
  const list = useRef<BrowserView[]>([])
  const seen = useRef<Record<string, string>>({})
  list.current = browsers ?? []

  const fetchOne = useCallback(async (b: BrowserView) => {
    seen.current[b.sessionId] = thumbKey(b)
    try {
      const src = await api.browserThumbnail(b.sessionId, 640)
      setThumbs((t) => ({ ...t, [b.sessionId]: { src } }))
    } catch (e) {
      const blank = typeof e === 'object' && e !== null && (e as { code?: string }).code === 'blank_page'
      setThumbs((t) => ({ ...t, [b.sessionId]: t[b.sessionId]?.src && !blank ? t[b.sessionId] : { blank, failed: !blank } }))
    }
  }, [])
  const refreshAll = useCallback(async () => void (await Promise.all(list.current.map(fetchOne))), [fetchOne])

  // new or changed pages; closed browsers are forgotten
  const key = (browsers ?? []).map((b) => `${b.sessionId}|${thumbKey(b)}`).join(',')
  useEffect(() => {
    const live = new Set(list.current.map((b) => b.sessionId))
    for (const sid of Object.keys(seen.current)) if (!live.has(sid)) delete seen.current[sid]
    setThumbs((t) => Object.fromEntries(Object.entries(t).filter(([k]) => live.has(k))))
    if (isActive()) for (const b of changedSessions(seen.current, list.current)) void fetchOne(b)
  }, [key, fetchOne])

  useEffect(() => {
    const stop = startPolling(refreshAll, isActive, 3000, false)
    const wake = () => {
      if (isActive()) void refreshAll()
    }
    window.addEventListener('focus', wake)
    document.addEventListener('visibilitychange', wake)
    return () => {
      stop()
      window.removeEventListener('focus', wake)
      document.removeEventListener('visibilitychange', wake)
    }
  }, [refreshAll])

  return thumbs
}

/** The person opened this browser's window for the agent that waits now: they can hand it back. */
export function canHandBack(h: Pick<HandoffView, 'sessionId' | 'opened'> | null | undefined, sessionId: string): boolean {
  return !!h && h.opened && h.sessionId === sessionId
}

/** The browsers open now, shown as the first section of the Profiles screen; nothing when none is open. */
export function RunningBrowsers({ onOpenIdentity }: { onOpenIdentity: (id: string) => void }) {
  const { browsers, browsersError, reloadBrowsers, account, snap, toast } = useApp()
  const { t, tn } = useI18n()
  const thumbs = useThumbnails(browsers)
  const [closing, setClosing] = useState<BrowserView | null>(null)
  const [busy, setBusy] = useState<string | null>(null)

  const plan = account?.state === 'in' ? account.account.plan : null

  const run = async (key: string, f: () => Promise<unknown>, failTitle: string) => {
    setBusy(key)
    try {
      await f()
    } catch (e) {
      if (!isSignInCancel(e)) toast({ tone: 'error', title: failTitle, body: errorText(e) })
    } finally {
      setBusy(null)
    }
  }

  const openWindow = (b: BrowserView) =>
    run(b.sessionId, () => (snap?.handoff?.sessionId === b.sessionId ? api.handoffOpen() : api.browserShow(b.sessionId)), t('browsers.failed.forward', { name: b.identityName }))
  const handBack = (b: BrowserView) => run(b.sessionId, () => api.handoffDone(), t('browsers.failed.tuck', { name: b.identityName }))
  const tuck = (b: BrowserView) => run(b.sessionId, () => api.browserTuck(b.sessionId), t('browsers.failed.tuck', { name: b.identityName }))
  const close = (b: BrowserView) =>
    run(b.sessionId, async () => {
      await api.browserClose(b.sessionId)
      toast({ tone: 'success', title: t('browsers.closed', { name: b.identityName }), body: t('browsers.closed.body') })
    }, t('browsers.failed.close', { name: b.identityName }))

  if (browsersError) {
    return (
      <div className="err-panel" role="alert">
        <div className="err-panel__title">
          <CircleAlert />
          {t('browsers.loadFailed')}
        </div>
        <p>{browsersError}</p>
        <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={reloadBrowsers}>
          {t('common.tryAgain')}
        </button>
      </div>
    )
  }
  if (!browsers || browsers.length === 0) return null

  return (
    <section className="brunning" aria-labelledby="b-running">
      <h2 className="section__title" id="b-running">
        {t('browsers.running.title')}
      </h2>
      <p className="section__lead">{t('browsers.running.lead')}</p>
      {plan && browsers.length > plan.maxConcurrentBrowsers && (
        <p className="plan-note">
          {tn('browsers.planLimit', browsers.length, { plan: plan.name, max: plan.maxConcurrentBrowsers })}
        </p>
      )}
      <ul className="bgrid" aria-label={t('browsers.running.label')}>
        {browsers.map((b) => (
          <BrowserCard
            key={b.sessionId}
            b={b}
            thumb={thumbs[b.sessionId]}
            busy={busy === b.sessionId}
            onOpen={() => void openWindow(b)}
            onTuck={() => void tuck(b)}
            onHandBack={canHandBack(snap?.handoff, b.sessionId) ? () => void handBack(b) : undefined}
            onClose={() => (agentIsUsing(b) ? setClosing(b) : void close(b))}
            onDetail={() => onOpenIdentity(b.identityId)}
          />
        ))}
      </ul>
      {closing && (
        <Dialog label={t('browsers.close.label', { name: closing.identityName })} onClose={() => setClosing(null)} size="sm">
          <CloseText b={closing} />
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setClosing(null)} data-autofocus>
              {t('browsers.close.keep')}
            </button>
            <button
              className="bw-btn bw-btn--danger"
              onClick={() => {
                const b = closing
                setClosing(null)
                void close(b)
              }}
            >
              {t('browsers.closeBrowser')}
            </button>
          </div>
        </Dialog>
      )}
    </section>
  )
}

export function BrowserCard({
  b,
  thumb,
  busy,
  onOpen,
  onTuck,
  onHandBack,
  onClose,
  onDetail,
}: {
  b: BrowserView
  thumb?: Thumb
  busy: boolean
  onOpen: () => void
  onTuck: () => void
  /** Set while the person has the window open for a waiting agent. */
  onHandBack?: () => void
  onClose: () => void
  onDetail: () => void
}) {
  const { lang, t } = useI18n()
  const page = pageLine(b, t)
  const pill = browserPill(b.status, t)
  const meta = usingLine(b, () => t('browsers.meta.openedByYou', { when: relativeTime(b.startedAt, lang, { t }) }), t)
  return (
    <li className={`bcard bcard--${b.status}`}>
      <div className="bcard__stage">
        <div className="bcard__window">
          <div className="bcard__bar" aria-hidden="true">
            <span className="bcard__lights" />
            {/* i18n-ignore: a URL */}
            <span className="bcard__host">{page.host ?? 'about:blank'}</span>
          </div>
          <div className="bcard__shot">
            {thumb?.src ? (
              <img src={thumb.src} alt={t('browsers.shows', { name: b.identityName, title: page.title })} draggable={false} />
            ) : thumb?.blank || page.host === null ? (
              <span className="bcard__note">{t('browsers.blankPage')}</span>
            ) : thumb?.failed ? (
              <span className="bcard__note">{t('browsers.noPreview')}</span>
            ) : (
              <span className="skeleton" style={{ position: 'absolute', inset: 0, borderRadius: 0 }} />
            )}
          </div>
        </div>
        <span className="bcard__mound" aria-hidden="true" />
      </div>
      <div className="bcard__body">
        <div className="bcard__who">
          <Avatar name={b.identityName} tone={b.tone} size="xs" />
          <button className="link-btn bcard__name" onClick={onDetail} aria-label={t('browsers.details', { name: b.identityName })}>
            {b.identityName}
          </button>
          <span aria-live="polite">
            <span className={pill.cls}>{pill.text}</span>
          </span>
        </div>
        <div className="bcard__title" title={page.title}>
          {page.title}
        </div>
        <div className="bcard__meta">{meta}</div>
        <div className="bcard__actions">
          {onHandBack && (
            <button className="bw-btn bw-btn--primary bw-btn--sm" onClick={onHandBack} disabled={busy} aria-busy={busy || undefined}>
              <Undo2 />
              {t('handoff.handBack')}
            </button>
          )}
          {b.shown && b.status !== 'needs' ? (
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={onTuck} disabled={busy} aria-busy={busy || undefined}>
              <EyeOff />
              {t('browsers.tuckAway')}
            </button>
          ) : (
            <button
              className={b.status === 'needs' && !onHandBack ? 'bw-btn bw-btn--glow bw-btn--sm' : 'bw-btn bw-btn--secondary bw-btn--sm'}
              onClick={onOpen}
              disabled={busy}
              aria-busy={busy || undefined}
            >
              <AppWindow />
              {t('browsers.openWindow')}
            </button>
          )}
          <button className="bw-btn bw-btn--ghost bw-btn--sm bcard__close" onClick={onClose} disabled={busy} aria-label={t('browsers.close.label', { name: b.identityName })} title={t('browsers.closeBrowser')}>
            <X />
            {t('common.close')}
          </button>
        </div>
      </div>
    </li>
  )
}

/** Title and text of the close confirm, shared with the identity page. */
export function CloseText({ b }: { b: BrowserView }) {
  const { t } = useI18n()
  const agent = closingAgent(b)
  const place = pageLine(b, t).host
  return (
    <>
      <h2 className="dialog__title">
        {agent ? t('browsers.closeText.title', { name: b.identityName, agent }) : t('browsers.closeText.titleAnon', { name: b.identityName })}
      </h2>
      <p className="dialog__text">
        {agent
          ? place
            ? t('browsers.closeText.text', { agent, place })
            : t('browsers.closeText.textNoPage', { agent })
          : place
            ? t('browsers.closeText.textAnon', { place })
            : t('browsers.closeText.textAnonNoPage')}
      </p>
    </>
  )
}

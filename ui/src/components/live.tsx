import { useEffect, useRef, useState } from 'react'
import { AppWindow, ChevronDown, EyeOff, Lock, Minimize2 } from 'lucide-react'
import { api, type BrowserView, type HandoffView, type LiveMessage } from '../bridge'
import { browserPill, pageLine, startPolling, thumbKey } from '../lib/browsers'
import { frameState, frameWidth, type FrameState } from '../lib/live'
import { useI18n } from '../i18n'
import type { T } from '../i18n'
import { Avatar } from './ui'

/** CSS width of the frame in the panel (352 px wide with 16 px padding). */
export const FRAME_CSS_WIDTH = 320

/** True while the app window is visible. */
export function useWindowVisible(): boolean {
  const [v, setV] = useState(() => typeof document === 'undefined' || document.visibilityState === 'visible')
  useEffect(() => {
    const on = () => setV(document.visibilityState === 'visible')
    document.addEventListener('visibilitychange', on)
    return () => document.removeEventListener('visibilitychange', on)
  }, [])
  return v
}

/** True while the window is narrower than `px`. */
export function useNarrow(px = 960): boolean {
  const q = `(max-width: ${px - 0.02}px)`
  const [n, setN] = useState(() => typeof matchMedia !== 'undefined' && matchMedia(q).matches)
  useEffect(() => {
    const m = matchMedia(q)
    const on = () => setN(m.matches)
    m.addEventListener('change', on)
    on()
    return () => m.removeEventListener('change', on)
  }, [q])
  return n
}

export interface LiveFeed {
  src?: string
  state: FrameState
}

interface Times {
  startedAt: number | null
  lastScreencastAt: number | null
  lastCaptureAt: number | null
  changedAt: number | null
  src?: string
}

const NO_TIMES: Times = { startedAt: null, lastScreencastAt: null, lastCaptureAt: null, changedAt: null }

/**
 * Pictures of a browser's page and what they can claim. While `wanted`, a live view streams them
 * (or, if it cannot start, a capture every 2 s); otherwise the last picture stays and is
 * refreshed once when the page changes while the app window is visible. A view the shell
 * stopped (window hidden, or replaced) starts again when the window is visible.
 */
export function useLiveFeed(b: BrowserView | null, wanted: boolean, activityAt: number, windowVisible: boolean): LiveFeed {
  const width = frameWidth(FRAME_CSS_WIDTH, typeof devicePixelRatio === 'number' ? devicePixelRatio : 1)
  const [times, setTimes] = useState<Times & { sid?: string }>(NO_TIMES)
  const [round, setRound] = useState(0)
  const [now, setNow] = useState(() => Date.now())
  const killed = useRef(false)
  // a stop that raced the window coming back is retried once
  const retried = useRef(false)
  const sid = b?.sessionId

  const take = (id: string, src: string, source: 'screencast' | 'capture') => {
    const at = Date.now()
    setTimes((t) => {
      const base = t.sid === id ? t : { ...NO_TIMES, startedAt: at }
      return {
        ...base,
        sid: id,
        src,
        changedAt: base.src !== src ? at : base.changedAt,
        lastScreencastAt: source === 'screencast' ? at : base.lastScreencastAt,
        lastCaptureAt: source === 'capture' ? at : base.lastCaptureAt,
      }
    })
  }

  // a view the shell stopped starts again once the window is back
  useEffect(() => {
    const again = () => {
      if (killed.current && document.visibilityState === 'visible') {
        killed.current = false
        setRound((n) => n + 1)
      }
    }
    window.addEventListener('focus', again)
    document.addEventListener('visibilitychange', again)
    return () => {
      window.removeEventListener('focus', again)
      document.removeEventListener('visibilitychange', again)
    }
  }, [])

  useEffect(() => {
    if (!wanted) return
    const t = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(t)
  }, [wanted])

  useEffect(() => {
    if (!sid || !wanted) return
    let cancelled = false
    let viewId: string | null = null
    let stopPolling: (() => void) | null = null
    killed.current = false
    const at = Date.now()
    setTimes((t) => (t.sid === sid ? { ...t, startedAt: at, lastScreencastAt: null, lastCaptureAt: null } : { ...NO_TIMES, sid, startedAt: at }))
    setNow(at)
    const onMessage = (m: LiveMessage) => {
      if (cancelled) return
      if (m.type === 'frame') {
        retried.current = false
        take(sid, m.src, m.source)
      } else if (m.type === 'stopped') {
        killed.current = true
        if (document.visibilityState === 'visible' && !retried.current) {
          retried.current = true
          setTimeout(() => {
            if (!cancelled && killed.current && document.visibilityState === 'visible') {
              killed.current = false
              setRound((n) => n + 1)
            }
          }, 1500)
        }
      }
    }
    api
      .liveViewStart(sid, width, onMessage)
      .then((id) => {
        if (cancelled) void api.liveViewStop(id)
        else viewId = id
      })
      .catch(() => {
        if (cancelled) return
        stopPolling = startPolling(
          async () => {
            const src = await api.browserThumbnail(sid, width)
            if (!cancelled) take(sid, src, 'capture')
          },
          () => document.visibilityState === 'visible',
          2000,
        )
      })
    return () => {
      cancelled = true
      if (viewId) void api.liveViewStop(viewId)
      stopPolling?.()
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sid, wanted, width, round])

  // paused: one picture when the page changes, only while someone can see it
  const key = b ? thumbKey(b) : ''
  useEffect(() => {
    if (!sid || wanted || !windowVisible) return
    let cancelled = false
    api
      .browserThumbnail(sid, width)
      .then((src) => !cancelled && take(sid, src, 'capture'))
      .catch(() => {})
    return () => {
      cancelled = true
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sid, key, wanted, width, windowVisible])

  const mine = times.sid === sid ? times : NO_TIMES
  return {
    src: mine.src,
    state: frameState({ wanted, startedAt: mine.startedAt, lastScreencastAt: mine.lastScreencastAt, lastCaptureAt: mine.lastCaptureAt, changedAt: mine.changedAt, activityAt, now }),
  }
}

function badge(s: FrameState, t: T): { text: string; live: boolean } | null {
  switch (s.kind) {
    case 'live':
      return { text: t('live.badge.live'), live: true }
    case 'updated':
      return { text: s.ageS <= 1 ? t('live.badge.updatedNow') : t('live.badge.updatedAgo', { s: s.ageS }), live: false }
    case 'stale':
    case 'paused':
      return { text: t('live.badge.paused'), live: false }
    case 'connecting':
      return null
  }
}

function useAspect(): [string, (e: React.SyntheticEvent<HTMLImageElement>) => void] {
  const [ratio, setRatio] = useState('16 / 10')
  const onLoad = (e: React.SyntheticEvent<HTMLImageElement>) => {
    const { naturalWidth: w, naturalHeight: h } = e.currentTarget
    // keep the frame between a wide window and a tall phone-like one
    if (w > 0 && h > 0) setRatio(`${w} / ${Math.min(Math.max(h, w * 0.5), w * 1.4)}`)
  }
  return [ratio, onLoad]
}

function Frame({ b, feed, onOpen, disabled }: { b: BrowserView; feed: LiveFeed; onOpen: () => void; disabled?: boolean }) {
  const { t } = useI18n()
  const page = pageLine(b, t)
  const title = page.title
  const [ratio, onLoad] = useAspect()
  const tag = badge(feed.state, t)
  return (
    <button className="lview__frame" onClick={onOpen} disabled={disabled} aria-label={t('live.frame.label', { name: b.identityName, title })}>
      <span className="lview__bar" aria-hidden="true">
        <span className="bcard__lights" />
        {b.url?.startsWith('https:') ? <Lock /> : null}
        {/* i18n-ignore: a URL */}
        <span className="lview__host">{page.host ?? 'about:blank'}</span>
      </span>
      <span className="lview__shot" style={{ aspectRatio: ratio }}>
        {feed.src ? (
          <img src={feed.src} alt="" draggable={false} onLoad={onLoad} className={feed.state.kind === 'stale' ? 'is-stale' : undefined} />
        ) : page.host === null ? (
          <span className="lview__note">{t('browsers.blankPage')}</span>
        ) : feed.state.kind === 'stale' ? (
          <span className="lview__note">{t('live.noPicture')}</span>
        ) : (
          <span className="skeleton" style={{ position: 'absolute', inset: 0, borderRadius: 0 }} />
        )}
        {tag && feed.src && <span className={`lview__badge${tag.live ? ' is-live' : ''}`}>{tag.text}</span>}
        <span className="lview__hint" aria-hidden="true">
          <AppWindow />
          {t('live.openWindow')}
        </span>
      </span>
    </button>
  )
}

export interface LiveActions {
  /** Brings the window forward (or opens the handoff window when this browser is waiting). */
  onOpen: () => void
  onTuck: () => void
}

interface PanelProps extends LiveActions {
  b: BrowserView
  sessions: BrowserView[]
  onPick: (sessionId: string) => void
  handoff: HandoffView | null
  feed: LiveFeed
  busy: boolean
  agent: string
  running: boolean
}

function Body({ b, sessions, onPick, handoff, feed, busy, agent, running, onOpen, onTuck }: PanelProps) {
  const { t } = useI18n()
  const title = pageLine(b, t).title
  const pill = browserPill(b.status, t)
  // the banner above owns this moment and its button
  const waiting = !!handoff && handoff.kind !== 'signin' && handoff.sessionId === b.sessionId
  const meta = waiting
    ? t('live.meta.waiting')
    : b.shown
      ? t('live.meta.shown')
      : running
        ? t('live.meta.working', { agent })
        : t('live.meta.done', { agent })
  return (
    <>
      <div className="lview__who">
        {sessions.length > 1 ? (
          <div className="lview__chips" role="radiogroup" aria-label={t('live.browserToShow')}>
            {sessions.map((s) => (
              <button key={s.sessionId} role="radio" aria-checked={s.sessionId === b.sessionId} className="lview__chip" onClick={() => onPick(s.sessionId)}>
                <Avatar name={s.identityName} tone={s.tone} size="xs" />
                {s.identityName}
                {s.status === 'needs' && <span className="dot dot--needs" aria-label={t('common.status.needs')} />}
              </button>
            ))}
          </div>
        ) : (
          <>
            <Avatar name={b.identityName} tone={b.tone} size="xs" />
            <span className="lview__name">{b.identityName}</span>
          </>
        )}
        <span aria-live="polite" className="lview__pill">
          <span className={pill.cls}>{pill.text}</span>
        </span>
      </div>
      <Frame b={b} feed={feed} onOpen={onOpen} disabled={busy} />
      {feed.state.kind === 'stale' && (
        <p className="lview__stale" role="status">
          {t('live.stale')}
        </p>
      )}
      <div className="lview__title" title={title}>
        {title}
      </div>
      <div className="lview__meta">{meta}</div>
      {!waiting && (
        <div className="lview__actions">
          {b.shown ? (
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={onTuck} disabled={busy} aria-busy={busy || undefined}>
              <EyeOff />
              {t('live.tuckAway')}
            </button>
          ) : (
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={onOpen} disabled={busy} aria-busy={busy || undefined}>
              <AppWindow />
              {t('live.openWindow')}
            </button>
          )}
        </div>
      )}
    </>
  )
}

/** What the hidden browser shows while the agent works, docked to the right of the conversation. */
export function LivePanel(props: PanelProps) {
  const { t } = useI18n()
  const needs = props.b.status === 'needs'
  return (
    <aside className={`lview${needs ? ' lview--needs' : ''}`} aria-label={t('live.panel.label')}>
      <Body {...props} />
    </aside>
  )
}

/**
 * Narrow window: a compact chip in the top bar (picture, name, status) that opens the same panel
 * as a sheet over the conversation. Nothing covers the thread until the person asks.
 */
export function LiveChip({ b, feed, open, onToggle }: { b: BrowserView; feed: LiveFeed; open: boolean; onToggle: () => void }) {
  const { t } = useI18n()
  const dot = b.status === 'needs' ? 'needs' : b.status === 'tucked' ? 'idle' : 'working'
  return (
    <button className="lview-chip" aria-expanded={open} aria-haspopup="dialog" onClick={onToggle} aria-label={t('live.chip.label', { name: b.identityName })}>
      <span className="lview-chip__shot" aria-hidden="true">
        {feed.src ? <img src={feed.src} alt="" draggable={false} /> : null}
      </span>
      <span className="lview-chip__name">{b.identityName}</span>
      <span className={`dot dot--${dot}`} aria-hidden="true" />
      <ChevronDown className="chev" />
    </button>
  )
}

export function LiveSheet(props: PanelProps & { onClose: () => void }) {
  const { t } = useI18n()
  const ref = useRef<HTMLDivElement>(null)
  // the latest onClose, without re-running the effects on every render (frames re-render often)
  const close = useRef(props.onClose)
  close.current = props.onClose
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && close.current()
    const onDown = (e: PointerEvent) => {
      const t = e.target as Element | null
      if (ref.current && t && !ref.current.contains(t) && !t.closest('.lview-chip')) close.current()
    }
    window.addEventListener('keydown', onKey)
    window.addEventListener('pointerdown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('pointerdown', onDown)
    }
  }, [])
  // focus moves into the sheet once, when it opens
  useEffect(() => {
    ref.current?.querySelector<HTMLElement>('.lview__frame')?.focus()
  }, [])
  return (
    <div ref={ref} className={`lview lview--sheet${props.b.status === 'needs' ? ' lview--needs' : ''}`} role="dialog" aria-label={t('live.panel.label')}>
      <button className="bw-btn bw-btn--ghost bw-btn--icon bw-btn--sm lview__collapse" aria-label={t('common.close')} title={t('common.close')} onClick={() => close.current()}>
        <Minimize2 />
      </button>
      <Body {...props} />
    </div>
  )
}

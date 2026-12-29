import { useEffect, useRef, useState, type ReactNode } from 'react'
import { CircleAlert, CircleCheck, X } from 'lucide-react'
import type { IdentityStatus } from '../bridge'
import { EyesGlyph } from './brand'
import { dialogStack } from '../lib/dialogStack'
import { useI18n, tEn, type T } from '../i18n'

export function Avatar({ name, tone, size }: { name: string; tone: number; size?: 'xs' | 'sm' | 'md' }) {
  const cls = ['bw-avatar', `tone-${tone}`, size === 'sm' ? 'bw-avatar--sm' : size === 'xs' ? 'bw-avatar--xs' : ''].join(' ')
  return (
    <span className={cls} aria-hidden="true">
      {name.trim().charAt(0).toUpperCase() || '?'}
    </span>
  )
}

const PILL: Record<IdentityStatus, { cls: string; key: string }> = {
  needs: { cls: 'bw-pill bw-pill--needs', key: 'common.status.needs' },
  working: { cls: 'bw-pill bw-pill--working', key: 'common.status.working' },
  idle: { cls: 'bw-pill bw-pill--idle', key: 'common.status.tucked' },
  stopped: { cls: 'bw-pill bw-pill--error', key: 'common.status.stopped' },
}

export function StatusPill({ status }: { status: IdentityStatus }) {
  const { t } = useI18n()
  const p = PILL[status]
  return <span className={p.cls}>{t(p.key)}</span>
}

export function statusText(status: IdentityStatus, t: T = tEn): string {
  return t(PILL[status].key)
}

/** Modal dialog: focus moves in, Esc closes, focus returns to the opener. */
export function Dialog({
  label,
  onClose,
  children,
  size,
  plain,
}: {
  label: string
  onClose: () => void
  children: ReactNode
  size?: 'sm'
  plain?: boolean
}) {
  const ref = useRef<HTMLDivElement>(null)
  // the latest onClose, so a new callback does not re-register the dialog (that would move it
  // to the top of the stack and steal focus)
  const close = useRef(onClose)
  close.current = onClose
  useEffect(() => {
    const opener = document.activeElement as HTMLElement | null
    const el = ref.current
    const token = {}
    const remove = dialogStack.push(token)
    const first = el?.querySelector<HTMLElement>('[data-autofocus]') ?? el?.querySelector<HTMLElement>('button, input, textarea, [href]')
    first?.focus()
    const onKey = (e: KeyboardEvent) => {
      // stacked dialogs all listen here; only the topmost one reacts
      if (!dialogStack.isTop(token)) return
      if (e.key === 'Escape') {
        e.stopPropagation()
        close.current()
      }
      if (e.key === 'Tab' && el) {
        const f = Array.from(el.querySelectorAll<HTMLElement>('button:not(:disabled), input, textarea, [href], [tabindex="0"]'))
        if (!f.length) return
        const a = f[0]
        const z = f[f.length - 1]
        if (e.shiftKey && document.activeElement === a) {
          e.preventDefault()
          z.focus()
        } else if (!e.shiftKey && document.activeElement === z) {
          e.preventDefault()
          a.focus()
        }
      }
    }
    document.addEventListener('keydown', onKey)
    return () => {
      remove()
      document.removeEventListener('keydown', onKey)
      opener?.focus?.()
    }
  }, [])
  return (
    <div className={plain ? 'scrim scrim--plain' : 'scrim'} onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      {plain ? (
        <div ref={ref} role="dialog" aria-modal="true" aria-label={label}>
          {children}
        </div>
      ) : (
        <div ref={ref} className={size === 'sm' ? 'dialog dialog--sm' : 'dialog'} role="dialog" aria-modal="true" aria-label={label}>
          {children}
        </div>
      )}
    </div>
  )
}

/** Menu popover with arrow-key navigation; Esc closes and refocuses the trigger. */
export function Menu({
  trigger,
  children,
  align,
  label,
  fixed,
}: {
  trigger: (p: { open: boolean; toggle: () => void; ref: React.RefObject<HTMLButtonElement> }) => ReactNode
  children: (close: () => void) => ReactNode
  align?: 'right'
  label: string
  /** Place the popover against the window instead of the trigger's box (inside scrolling lists, which would clip it). */
  fixed?: boolean
}) {
  const [open, setOpen] = useState(false)
  const [at, setAt] = useState<React.CSSProperties | undefined>(undefined)
  const btn = useRef<HTMLButtonElement>(null)
  const pop = useRef<HTMLDivElement>(null)
  const close = () => {
    setOpen(false)
    btn.current?.focus()
  }
  useEffect(() => {
    if (!open) return
    const items = () => Array.from(pop.current?.querySelectorAll<HTMLElement>('[role^="menuitem"]:not(:disabled)') ?? [])
    // a menu with a search box starts in it
    ;(pop.current?.querySelector<HTMLElement>('[data-autofocus]') ?? items()[0])?.focus()
    const onKey = (e: KeyboardEvent) => {
      const list = items()
      const i = list.indexOf(document.activeElement as HTMLElement)
      const typing = document.activeElement instanceof HTMLInputElement
      if (e.key === 'ArrowDown') {
        e.preventDefault()
        list[(i + 1) % list.length]?.focus()
      } else if (e.key === 'ArrowUp') {
        e.preventDefault()
        list[(i - 1 + list.length) % list.length]?.focus()
      } else if (e.key === 'Home' && !typing) list[0]?.focus()
      else if (e.key === 'End' && !typing) list[list.length - 1]?.focus()
    }
    // caught before a dialog around the menu sees it: Escape closes only the menu
    const onEscape = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      e.stopPropagation()
      close()
    }
    const onDown = (e: MouseEvent) => {
      if (!pop.current?.contains(e.target as Node) && !btn.current?.contains(e.target as Node)) setOpen(false)
    }
    // a fixed popover would stay behind while its list scrolls away
    const onScroll = (e: Event) => fixed && !pop.current?.contains(e.target as Node) && setOpen(false)
    document.addEventListener('keydown', onKey)
    document.addEventListener('keydown', onEscape, true)
    document.addEventListener('mousedown', onDown)
    document.addEventListener('scroll', onScroll, true)
    return () => {
      document.removeEventListener('keydown', onKey)
      document.removeEventListener('keydown', onEscape, true)
      document.removeEventListener('mousedown', onDown)
      document.removeEventListener('scroll', onScroll, true)
    }
  }, [open, fixed])
  const toggle = () => {
    if (!open && fixed && btn.current) {
      const r = btn.current.getBoundingClientRect()
      // near the bottom of the window the popover opens upward
      const v: React.CSSProperties = r.bottom + 240 > window.innerHeight ? { top: 'auto', bottom: window.innerHeight - r.top + 6 } : { top: r.bottom + 6 }
      const h: React.CSSProperties = align === 'right' ? { left: 'auto', right: Math.max(8, window.innerWidth - r.right) } : { left: r.left }
      setAt({ position: 'fixed', ...v, ...h })
    }
    setOpen((o) => !o)
  }
  return (
    <span className="pop-anchor">
      {trigger({ open, toggle, ref: btn })}
      {open && (
        <div ref={pop} className={align === 'right' ? 'pop pop--right' : 'pop'} style={fixed ? at : undefined} role="menu" aria-label={label}>
          {children(close)}
        </div>
      )}
    </span>
  )
}

export interface ToastMsg {
  id: number
  tone: 'success' | 'warning' | 'error'
  title: string
  body?: string
  /** Tells of the engine download: goes away once the engine is ready. */
  about?: 'engine'
}

export function Toasts({ items, dismiss }: { items: ToastMsg[]; dismiss: (id: number) => void }) {
  return (
    <div className="toasts" aria-live="polite">
      {items.map((t) => (
        <ToastItem key={t.id} t={t} dismiss={dismiss} />
      ))}
    </div>
  )
}

function ToastItem({ t, dismiss }: { t: ToastMsg; dismiss: (id: number) => void }) {
  const { t: tr } = useI18n()
  const [paused, setPaused] = useState(false)
  useEffect(() => {
    if (t.tone !== 'success' || paused) return
    const timer = setTimeout(() => dismiss(t.id), 4000)
    return () => clearTimeout(timer)
  }, [t, paused, dismiss])
  return (
    <div
      className={`bw-toast bw-toast--${t.tone}`}
      role={t.tone === 'success' ? 'status' : 'alert'}
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
      onFocus={() => setPaused(true)}
      onBlur={() => setPaused(false)}
    >
      <div className="bw-toast__icon">{t.tone === 'success' ? <CircleCheck /> : <CircleAlert />}</div>
      <div>
        <div className="bw-toast__title">{t.title}</div>
        {t.body && <div className="bw-toast__body">{t.body}</div>}
      </div>
      <button className="bw-btn bw-btn--ghost bw-btn--icon bw-btn--sm" aria-label={tr('common.dismiss')} onClick={() => dismiss(t.id)}>
        <X />
      </button>
    </div>
  )
}

export function NeedsIcon() {
  return (
    <span className="bw-toast__icon" style={{ background: 'var(--bw-brand-hole)', color: 'var(--bw-glow)' }}>
      <EyesGlyph />
    </span>
  )
}

export function Skeleton({ w, h = 12 }: { w: number | string; h?: number }) {
  return <span className="skeleton" style={{ display: 'block', width: w, height: h }} />
}

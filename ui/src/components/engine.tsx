import { CircleAlert, RefreshCw } from 'lucide-react'
import type { KernelDownload } from '../bridge'
import { useI18n } from '../i18n'
import { downloadTitle, percent, progressText } from '../lib/engine'

/** A progress bar; without a percent it shows an indeterminate stripe. */
export function ProgressBar({ value, label }: { value: number | null; label: string }) {
  return (
    <div
      className={value === null ? 'bw-progress bw-progress--busy' : 'bw-progress'}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={value ?? undefined}
    >
      <span className="bw-progress__bar" style={value === null ? undefined : { width: `${value}%` }} />
    </div>
  )
}

/**
 * The engine download: progress while it runs; the reason and "Try again" after it failed.
 * `hint` is the line under the bar while it runs.
 */
export function EngineDownload({ d, hint, onRetry, retrying }: { d: KernelDownload; hint?: string; onRetry: () => void; retrying: boolean }) {
  const { t } = useI18n()
  const title = downloadTitle(d, t)
  if (d.error) {
    return (
      <div className="engine-dl engine-dl--failed" role="alert">
        <div className="engine-dl__title">
          <CircleAlert />
          {title}
        </div>
        <p className="engine-dl__text">{d.error}</p>
        <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={onRetry} disabled={retrying} aria-busy={retrying || undefined}>
          <RefreshCw />
          {t('common.tryAgain')}
        </button>
      </div>
    )
  }
  const p = percent(d)
  return (
    <div className="engine-dl" aria-live="polite">
      <div className="engine-dl__head">
        <span className="engine-dl__title">{title}</span>
        <span className="engine-dl__pct tnum">{p === null ? '' : `${p}%`}</span>
      </div>
      <ProgressBar value={p} label={title} />
      <div className="engine-dl__meta tnum">
        {hint ? t('engine.download.withHint', { progress: progressText(d, t), hint }) : progressText(d, t)}
      </div>
    </div>
  )
}

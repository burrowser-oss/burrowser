import { useCallback, useEffect, useState } from 'react'
import { ChevronRight, RefreshCw } from 'lucide-react'
import { api, errorText, type KernelCatalog, type KernelInstalled, type KernelStatus } from '../bridge'
import { Dialog } from '../components/ui'
import { useI18n, tEn, type T } from '../i18n'
import { EngineDownload } from '../components/engine'
import { activeOf, autoUpdateHint, checkResult, engineRow, engineRowHint, lastChecked } from '../lib/engine'
import { formatBytes } from '../lib/browsers'
import { shortPath } from '../lib/paths'
import { useApp } from '../store'

const SOURCE_KEY: Record<NonNullable<KernelStatus['source']>, string> = {
  env: 'engine.source.env',
  dev: 'engine.source.dev',
  managed: 'engine.source.managed',
}

/** null while checking; 'error' when the check itself failed (not the same as a missing engine). */
export type KernelState = KernelStatus | 'error' | null

export function engineSummary(kernel: KernelState, downloading: boolean, t: T = tEn) {
  const line =
    kernel === null
      ? t('engine.summary.checking')
      : kernel === 'error'
        ? t('engine.summary.error')
        : kernel.found
          ? kernel.version
            ? t('engine.summary.version', { version: kernel.version })
            : t('engine.summary.found')
          : downloading
            ? t('engine.download.first')
            : t('engine.summary.notFound')
  const pill =
    kernel === null
      ? null
      : kernel === 'error'
        ? { cls: 'bw-pill bw-pill--warning', text: t('engine.pill.unknown') }
        : kernel.found
          ? { cls: 'bw-pill bw-pill--done', text: t('engine.pill.found') }
          : downloading
            ? { cls: 'bw-pill bw-pill--working', text: t('engine.pill.downloading') }
            : { cls: 'bw-pill bw-pill--error', text: t('engine.pill.missing') }
  return { line, pill }
}

export function EngineSection({ kernel, checkKernel }: { kernel: KernelState; checkKernel: () => void }) {
  const { snap, toast, engineDownload } = useApp()
  const { lang, t } = useI18n()
  const [cat, setCat] = useState<KernelCatalog | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [removing, setRemoving] = useState<KernelInstalled | null>(null)
  const [advanced, setAdvanced] = useState(false)

  const loadCatalog = useCallback(() => {
    api.kernelCatalog().then(setCat, () => setCat(null))
  }, [])
  useEffect(loadCatalog, [loadCatalog])
  // a download ended: the list and the status changed
  useEffect(
    () =>
      api.on('bw://kernel', (ev) => {
        if (ev.kind === 'progress') return
        loadCatalog()
        checkKernel()
      }),
    [loadCatalog, checkKernel],
  )

  const managed = !!cat?.managed
  const downloading = !!engineDownload && !engineDownload.error
  const { line, pill } = engineSummary(kernel, downloading, t)
  const k = kernel && kernel !== 'error' ? kernel : null
  const preview = snap?.engine === 'preview'
  const down = snap?.engine === 'unavailable' ? snap.engineError ?? t('engine.reasonUnknown') : null

  const act = async (key: string, f: () => Promise<KernelCatalog>, failTitle: string, ok?: (c: KernelCatalog) => { title: string; body?: string }) => {
    setBusy(key)
    try {
      const c = await f()
      setCat(c)
      checkKernel()
      if (ok) toast({ tone: 'success', ...ok(c) })
    } catch (e) {
      toast({ tone: 'error', title: failTitle, body: errorText(e) })
    } finally {
      setBusy(null)
    }
  }

  const checkUpdates = () => {
    const before = cat
    void act('check', () => api.kernelCheckUpdates(), t('engine.check.failed'), (after) => (before ? checkResult(before, after, t) : { title: t('engine.check.done') }))
  }
  const toggleAuto = async () => {
    if (!cat) return
    const next = !cat.autoUpdate
    setCat({ ...cat, autoUpdate: next })
    try {
      const saved = await api.kernelSetAutoUpdate(next)
      setCat((c) => (c ? { ...c, autoUpdate: saved } : c))
    } catch (e) {
      setCat((c) => (c ? { ...c, autoUpdate: !next } : c))
      toast({ tone: 'error', title: t('engine.auto.failed'), body: errorText(e) })
    }
  }
  const chooseVersion = (id: string, version: string, installed: boolean) =>
    void act(`use:${id}`, () => (installed ? api.kernelUse(id) : api.kernelInstall(id)), t('engine.use.failed', { version }), (c) =>
      c.active === id
        ? { title: t('engine.use.pinned', { version }), body: t('engine.use.pinnedBody') }
        : { title: t('engine.use.will', { version }), body: t('engine.note.next') },
    )
  const unpin = () => void act('unpin', () => api.kernelUse(null), t('engine.unpin.failed'), () => ({ title: t('engine.unpin.done') }))
  const remove = (r: KernelInstalled) =>
    void act(`remove:${r.id}`, () => api.kernelRemove(r.id), t('engine.remove.failed', { version: r.version }), () => ({ title: t('engine.remove.done', { version: r.version }) })).then(() =>
      setRemoving(null),
    )

  const current = cat ? activeOf(cat) : null
  const hint =
    kernel === null
      ? ' '
      : kernel === 'error'
        ? t('engine.hint.error')
        : kernel.found
          ? t('engine.hint.found')
          : downloading
            ? t('engine.hint.downloading')
            : managed
              ? t('engine.hint.missingManaged')
              : t('engine.hint.missing')

  return (
    <section aria-labelledby="s-engine">
      <h2 className="section__title" id="s-engine">
        {t('engine.title')}
      </h2>
      <div className="list">
        <div className="setting setting--top">
          <div className="grow">
            <div className="row" style={{ gap: 10 }} aria-live="polite">
              <span className="setting__label">{line}</span>
              {pill && <span className={pill.cls}>{pill.text}</span>}
            </div>
            <div className="setting__hint">
              {[hint, preview && kernel !== null ? t('engine.preview') : '', down ? t('engine.notStarted', { reason: down }) : '']
                .filter(Boolean)
                .reduce<string>((first, next) => (first ? t('common.sentences', { first, next }) : next), '')}
            </div>
            {managed && <div className="setting__hint">{lastChecked(cat?.lastCheckedAt, Date.now(), t, lang)}</div>}
            {k && (k.found || !managed) && (
              <dl className="kv engine-kv">
                <dt>{t('engine.location')}</dt>
                <dd className="mono engine-path" title={k.path ?? undefined}>
                  {k.path ? shortPath(k.path) : t('engine.unknown')}
                </dd>
                {k.source && (
                  <>
                    <dt>{t('engine.chosenFrom')}</dt>
                    <dd>{t(SOURCE_KEY[k.source])}</dd>
                  </>
                )}
                <dt>{t('engine.presence')}</dt>
                <dd>
                  {k.supportsPresence === true
                    ? t('engine.presence.yes')
                    : k.supportsPresence === false
                      ? t('engine.presence.no')
                      : t('engine.presence.unknown')}
                </dd>
              </dl>
            )}
          </div>
          {kernel === 'error' && (
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={checkKernel}>
              {t('engine.checkAgain')}
            </button>
          )}
          {managed && kernel !== 'error' && (
            <button
              className="bw-btn bw-btn--secondary bw-btn--sm"
              onClick={checkUpdates}
              disabled={busy === 'check' || downloading}
              aria-busy={busy === 'check' || undefined}
              title={downloading ? t('engine.downloadRunning') : undefined}
            >
              <RefreshCw />
              {t('engine.checkUpdates')}
            </button>
          )}
        </div>
        {engineDownload && (
          <div className="setting">
            <div className="grow">
              <EngineDownload d={engineDownload} onRetry={checkUpdates} retrying={busy === 'check'} />
            </div>
          </div>
        )}
        {cat?.lastFallback && (
          <div className="setting">
            <div className="grow">
              <div className="setting__label">{t('engine.fallback.title', { version: versionOf(cat, cat.lastFallback.to) })}</div>
              <div className="setting__hint">{t('engine.fallback.text', { version: versionOf(cat, cat.lastFallback.from) })}</div>
            </div>
          </div>
        )}
        {managed && cat && (
          <div className="setting">
            <div className="grow">
              <div className="setting__label" id="kernel-auto-label">
                {t('engine.auto.label')}
              </div>
              <div className="setting__hint">{autoUpdateHint(cat, t)}</div>
            </div>
            <button className="bw-switch" role="switch" aria-checked={cat.autoUpdate} aria-labelledby="kernel-auto-label" onClick={toggleAuto} />
            <span className="muted" style={{ minWidth: 24 }}>
              {cat.autoUpdate ? t('engine.auto.on') : t('engine.auto.off')}
            </span>
          </div>
        )}
      </div>

      {managed && cat && cat.installed.length > 0 && (
        <>
          <h3 className="subsection__title">{t('engine.installed')}</h3>
          <div className="list">
            {cat.installed.map((v) => {
              const r = engineRow(v, t)
              return (
                <div className="setting" key={v.id}>
                  <div className="grow">
                    <div className="row" style={{ gap: 8 }}>
                      <span className="setting__label tnum">{r.version}</span>
                      {r.pills.map((p) => (
                        <span key={p.text} className={p.cls}>
                          {p.text}
                        </span>
                      ))}
                    </div>
                    <div className="setting__hint">
                      {engineRowHint(r, t)}
                    </div>
                  </div>
                  <button
                    className="bw-btn bw-btn--ghost bw-btn--sm"
                    disabled={!!r.keep || busy !== null}
                    title={r.keep ?? undefined}
                    onClick={() => setRemoving(v)}
                    aria-label={t('engine.remove.label', { version: r.version })}
                  >
                    {t('common.remove')}
                  </button>
                </div>
              )
            })}
          </div>
        </>
      )}

      {managed && cat && (
        <div className="advanced">
          <button className="advanced__toggle" aria-expanded={advanced} aria-controls="engine-advanced" onClick={() => setAdvanced(!advanced)}>
            <ChevronRight className="advanced__chev" />
            {t('engine.advanced')}
          </button>
          {advanced && (
            <div id="engine-advanced">
              <p className="setting__hint advanced__lead">
                {t('engine.advanced.lead')}
              </p>
              {cat.catalogError && <p className="setting__hint">{t('engine.catalogError', { reason: cat.catalogError })}</p>}
              <div className="list">
                {cat.available.map((r) => {
                  const pinned = cat.pinned === r.id
                  const inUseNow = current?.id === r.id && !cat.pinned
                  return (
                    <div className="setting" key={r.id}>
                      <div className="grow">
                        <div className="row" style={{ gap: 8 }}>
                          <span className="setting__label tnum">{r.version}</span>
                          {pinned && <span className="bw-pill bw-pill--idle">{t('engine.pill.pinned')}</span>}
                        </div>
                        <div className="setting__hint">
                          {t(r.installed ? 'engine.available.installed' : 'engine.available.download', { label: r.label })}
                        </div>
                      </div>
                      {pinned ? (
                        <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={unpin} disabled={busy !== null} aria-busy={busy === 'unpin' || undefined}>
                          {t('engine.unpin')}
                        </button>
                      ) : (
                        <button
                          className="bw-btn bw-btn--secondary bw-btn--sm"
                          onClick={() => chooseVersion(r.id, r.version, r.installed)}
                          disabled={busy !== null || inUseNow || (downloading && !r.installed)}
                          aria-busy={busy === `use:${r.id}` || undefined}
                          title={inUseNow ? t('engine.keep.active') : undefined}
                        >
                          {t('engine.use')}
                        </button>
                      )}
                    </div>
                  )
                })}
                {cat.available.length === 0 && !cat.catalogError && (
                  <div className="setting">
                    <div className="setting__hint">{t('engine.loadingVersions')}</div>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      )}

      {removing && (
        <Dialog label={t('engine.remove.label', { version: removing.version })} onClose={() => setRemoving(null)} size="sm">
          <h2 className="dialog__title">{t('engine.remove.title', { version: removing.version })}</h2>
          <p className="dialog__text">
            {removing.sizeBytes ? t('engine.remove.textSize', { size: formatBytes(removing.sizeBytes, t) }) : t('engine.remove.text')}
          </p>
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setRemoving(null)} data-autofocus>
              {t('common.keepIt')}
            </button>
            <button
              className="bw-btn bw-btn--danger"
              aria-busy={busy === `remove:${removing.id}` || undefined}
              disabled={busy !== null}
              onClick={() => remove(removing)}
            >
              {t('common.remove')}
            </button>
          </div>
        </Dialog>
      )}
    </section>
  )
}

function versionOf(c: KernelCatalog, id: string): string {
  return c.installed.find((k) => k.id === id)?.version ?? id.split('-')[0]
}

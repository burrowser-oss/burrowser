import { useCallback, useEffect, useState } from 'react'
import { AppWindow, ChevronLeft, CircleAlert, CircleCheck, EyeOff, Info, Plus, Undo2, X } from 'lucide-react'
import { api, errorText, isSignInCancel, type IdentityDetail as Detail, type ProxyTestResult } from '../bridge'
import { Avatar, Dialog, Skeleton, StatusPill } from '../components/ui'
import {
  agentIsUsing,
  browserLabel,
  deviceLine,
  deviceName,
  deviceNote,
  fingerprintIntro,
  formatBytes,
  geoSourceLine,
  proxyForm,
  proxyInput,
  proxyTestLine,
  siteInitial,
  type ProxyField,
  type ProxyForm,
  type TestedProxy,
} from '../lib/browsers'
import { allGroups } from '../lib/scope'
import { useI18n } from '../i18n'
import { formatDate, relativeTime } from '../i18n/format'
import { useApp } from '../store'
import { ProfileExport } from '../components/ProfileExport'
import { DeleteCloudCopy, ProfileSync } from '../components/ProfileSync'
import { ProxyFields, ProxyModeTabs } from '../components/proxy'
import { CloseText, canHandBack } from './Browsers'

export function IdentityDetail({ id, onBack, backLabel }: { id: string; onBack: () => void; backLabel: string }) {
  const { identities, browsers, snap, toast, setIdentities, waitForEngine } = useApp()
  const { lang, t } = useI18n()
  const [d, setD] = useState<Detail | null>(null)
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<'clear' | 'delete' | 'close' | 'fingerprint' | null>(null)

  const view = identities?.find((i) => i.id === id)
  const synced = !!view?.sync && view.sync !== 'off'
  const [cloudCopy, setCloudCopy] = useState(false)
  const browser = browsers?.find((b) => b.identityId === id)
  const running = !!browser

  const load = useCallback(() => {
    setErr(null)
    api.identityDetail(id).then(setD, (e) => setErr(errorText(e)))
  }, [id])
  // reload when the browser opens or closes (signed-in sites come from the running browser)
  useEffect(load, [load, running])

  const act = async (key: string, f: () => Promise<unknown>, failTitle: string) => {
    setBusy(key)
    try {
      await f()
    } catch (e) {
      if (!isSignInCancel(e)) toast({ tone: 'error', title: failTitle, body: errorText(e) })
    } finally {
      setBusy(null)
    }
  }

  const name = d?.name ?? view?.name ?? ''

  return (
    <div className="scroll">
      <div className="page">
        <div className="backbar">
          <button className="bw-btn bw-btn--ghost bw-btn--sm back" onClick={onBack}>
            <ChevronLeft />
            {backLabel}
          </button>
        </div>

        {err && (
          <div className="err-panel" role="alert" style={{ marginTop: 16 }}>
            <div className="err-panel__title">
              <CircleAlert />
              {t('profile.loadFailed')}
            </div>
            <p>{err}</p>
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={load}>
              {t('common.tryAgain')}
            </button>
          </div>
        )}

        {!d && !err && (
          <div className="idhead" aria-busy="true" aria-label={t('profile.loading')}>
            <span className="skeleton" style={{ width: 64, height: 69, borderRadius: 'var(--bw-radius-arch)' }} />
            <div className="stack" style={{ gap: 10 }}>
              <Skeleton w={160} h={22} />
              <Skeleton w={240} h={12} />
            </div>
          </div>
        )}

        {d && (
          <>
            <header className="idhead">
              <Avatar name={d.name} tone={d.tone} size="md" />
              <div className="grow">
                <div className="row" style={{ gap: 12, flexWrap: 'wrap' }}>
                  <h1 className="page__title">{d.name}</h1>
                  {view && <StatusPill status={view.status} />}
                </div>
                <p className="idhead__meta">
                  {t('profile.head.line', {
                    status: running
                      ? browser.shown
                        ? t('profile.head.shown')
                        : browser.agent
                          ? t('profile.head.hiddenFor', { agent: browser.agent })
                          : t('profile.head.hidden')
                      : d.lastUsedAt
                        ? t('profile.head.lastUsed', { when: relativeTime(d.lastUsedAt, lang, { t }) })
                        : t('profile.head.neverUsed'),
                    made: t('profile.head.made', { date: formatDate(d.createdAt, lang, { month: 'long', day: 'numeric', year: 'numeric' }) }),
                  })}
                </p>
              </div>
              <div className="idhead__actions">
                {!running && (
                  <button
                    className="bw-btn bw-btn--primary"
                    onClick={() => !waitForEngine() && void act('open', () => api.browserOpen(id), t('profiles.openFailed', { name }))}
                    aria-busy={busy === 'open' || undefined}
                    disabled={busy === 'open'}
                  >
                    <AppWindow />
                    {t('profiles.openBrowser')}
                  </button>
                )}
                {running && !browser.shown && (
                  <button
                    className={view?.status === 'needs' ? 'bw-btn bw-btn--glow' : 'bw-btn bw-btn--secondary'}
                    onClick={() => void act('show', () => (snap?.handoff?.sessionId === browser.sessionId ? api.handoffOpen() : api.browserShow(browser.sessionId)), t('browsers.failed.forward', { name }))}
                    aria-busy={busy === 'show' || undefined}
                    disabled={busy === 'show'}
                  >
                    <AppWindow />
                    {t('browsers.openWindow')}
                  </button>
                )}
                {running && canHandBack(snap?.handoff, browser.sessionId) && (
                  <button
                    className="bw-btn bw-btn--primary"
                    onClick={() => void act('back', () => api.handoffDone(), t('browsers.failed.tuck', { name }))}
                    aria-busy={busy === 'back' || undefined}
                    disabled={busy === 'back'}
                  >
                    <Undo2 />
                    {t('handoff.handBack')}
                  </button>
                )}
                {running && browser.shown && view?.status !== 'needs' && (
                  <button
                    className="bw-btn bw-btn--secondary"
                    onClick={() => void act('tuck', () => api.browserTuck(browser.sessionId), t('browsers.failed.tuck', { name }))}
                    aria-busy={busy === 'tuck' || undefined}
                    disabled={busy === 'tuck'}
                  >
                    <EyeOff />
                    {t('browsers.tuckAway')}
                  </button>
                )}
                {running && (
                  <button
                    className="bw-btn bw-btn--ghost"
                    onClick={() => (agentIsUsing(browser) ? setConfirm('close') : void act('close', () => api.browserClose(browser.sessionId), t('browsers.failed.close', { name })))}
                    aria-busy={busy === 'close' || undefined}
                    disabled={busy === 'close'}
                  >
                    <X />
                    {t('browsers.closeBrowser')}
                  </button>
                )}
              </div>
            </header>

            <div className="settings">
              <Sites d={d} running={running} onOpen={() => !waitForEngine() && void act('open', () => api.browserOpen(id), t('profiles.openFailed', { name }))} />
              <Groups d={d} onSaved={setD} />
              <Fingerprint d={d} running={running} onNew={() => setConfirm('fingerprint')} />
              <Proxy d={d} onSaved={setD} />
              <StartPage d={d} onSaved={setD} />

              <ProfileSync id={id} name={d.name} running={running} onReplaced={load} />
              <ProfileExport id={id} name={d.name} running={running} />

              <section aria-labelledby="s-storage">
                <h2 className="section__title" id="s-storage">
                  {t('profile.storage.title')}
                </h2>
                <div className="list">
                  <div className="setting">
                    <div className="grow">
                      <div className="setting__label">{t('profile.storage.size', { size: formatBytes(d.diskBytes, t) })}</div>
                      <div className="setting__hint">
                        {running
                          ? t('profile.storage.closeFirst')
                          : t('profile.storage.hint')}
                      </div>
                    </div>
                    <button className="bw-btn bw-btn--secondary bw-btn--sm" disabled={running} onClick={() => setConfirm('clear')}>
                      {t('profile.clear.action')}
                    </button>
                  </div>
                </div>
              </section>

              <section aria-labelledby="s-danger">
                <h2 className="section__title" id="s-danger">
                  {t('profile.danger.title')}
                </h2>
                <div className="list list--danger">
                  <div className="setting">
                    <div className="grow">
                      <div className="setting__label">{t('profile.danger.label', { name: d.name })}</div>
                      <div className="setting__hint">{running ? t('profile.danger.closeFirst') : t('profile.danger.hint')}</div>
                    </div>
                    <button className="bw-btn bw-btn--danger bw-btn--sm" disabled={running} onClick={() => setConfirm('delete')}>
                      {t('profiles.delete')}
                    </button>
                  </div>
                </div>
              </section>
            </div>
          </>
        )}
      </div>

      {confirm === 'close' && browser && (
        <Dialog label={t('browsers.close.label', { name: browser.identityName })} onClose={() => setConfirm(null)} size="sm">
          <CloseText b={browser} />
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setConfirm(null)} data-autofocus>
              {t('browsers.close.keep')}
            </button>
            <button
              className="bw-btn bw-btn--danger"
              onClick={() => {
                setConfirm(null)
                void act('close', () => api.browserClose(browser.sessionId), t('browsers.failed.close', { name }))
              }}
            >
              {t('browsers.closeBrowser')}
            </button>
          </div>
        </Dialog>
      )}
      {confirm === 'fingerprint' && d && (
        <Dialog label={t('profile.newFp.label', { name: d.name })} onClose={() => setConfirm(null)} size="sm">
          <h2 className="dialog__title">{t('profile.newFp.title', { name: d.name })}</h2>
          <p className="dialog__text">
            {d.persona.device === 'Same as this computer'
              ? t('profile.newFp.textHost')
              : t('profile.newFp.text', { device: deviceName(d.persona.device.replace(/ \(.*\)$/, ''), t) })}
          </p>
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setConfirm(null)} data-autofocus>
              {t('profile.newFp.keep')}
            </button>
            <button
              className="bw-btn bw-btn--primary"
              aria-busy={busy === 'fingerprint' || undefined}
              disabled={busy === 'fingerprint'}
              onClick={() =>
                void act(
                  'fingerprint',
                  async () => {
                    setD(await api.identityNewFingerprint(id))
                    setConfirm(null)
                    toast({ tone: 'success', title: t('profile.newFp.done', { name: d.name }) })
                  },
                  t('profile.newFp.failed'),
                )
              }
            >
              {t('profile.fp.new')}
            </button>
          </div>
        </Dialog>
      )}
      {confirm === 'clear' && d && (
        <Dialog label={t('profile.clear.label', { name: d.name })} onClose={() => setConfirm(null)} size="sm">
          <h2 className="dialog__title">{t('profile.clear.title', { name: d.name })}</h2>
          <p className="dialog__text">{t('profile.clear.text', { name: d.name })}</p>
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setConfirm(null)} data-autofocus>
              {t('profile.clear.keep')}
            </button>
            <button
              className="bw-btn bw-btn--danger"
              aria-busy={busy === 'clear' || undefined}
              disabled={busy === 'clear'}
              onClick={() =>
                void act(
                  'clear',
                  async () => {
                    setD(await api.identityClearData(id))
                    setConfirm(null)
                    toast({ tone: 'success', title: t('profile.clear.done', { name: d.name }) })
                  },
                  t('profile.clear.failed'),
                )
              }
            >
              {t('profile.clear.action')}
            </button>
          </div>
        </Dialog>
      )}
      {confirm === 'delete' && d && (
        <Dialog label={t('profiles.delete.label', { name: d.name })} onClose={() => setConfirm(null)} size="sm">
          <h2 className="dialog__title">{t('profiles.delete.title', { name: d.name })}</h2>
          <p className="dialog__text">{t('profile.delete.text', { name: d.name })}</p>
          {synced && <DeleteCloudCopy on={cloudCopy} onChange={setCloudCopy} />}
          <div className="dialog__actions">
            <button className="bw-btn bw-btn--ghost" onClick={() => setConfirm(null)} data-autofocus>
              {t('common.keepIt')}
            </button>
            <button
              className="bw-btn bw-btn--danger"
              aria-busy={busy === 'delete' || undefined}
              disabled={busy === 'delete'}
              onClick={() =>
                void act(
                  'delete',
                  async () => {
                    setIdentities(await api.deleteIdentity(id, synced && cloudCopy))
                    toast({ tone: 'success', title: t('profiles.deleted', { name: d.name }) })
                    onBack()
                  },
                  t('profile.delete.failed', { name: d.name }),
                )
              }
            >
              {t('profiles.delete')}
            </button>
          </div>
        </Dialog>
      )}
    </div>
  )
}

function Sites({ d, running, onOpen }: { d: Detail; running: boolean; onOpen: () => void }) {
  const { lang, t, tn } = useI18n()
  return (
    <section aria-labelledby="s-sites">
      <h2 className="section__title" id="s-sites">
        {t('profile.sites.title')}
      </h2>
      <div className="list">
        {!d.sitesKnown || !running ? (
          <div className="setting">
            <div className="grow">
              <div className="setting__label">{t('profile.sites.openFirst')}</div>
              <div className="setting__hint">{t('profile.sites.openFirstHint')}</div>
            </div>
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={onOpen}>
              <AppWindow />
              {t('profiles.openBrowser')}
            </button>
          </div>
        ) : d.signedInSites.length === 0 ? (
          <div className="setting">
            <div className="grow">
              <div className="setting__label">{t('profile.sites.none')}</div>
              <div className="setting__hint">{t('profile.sites.noneHint')}</div>
            </div>
          </div>
        ) : (
          d.signedInSites.map((s) => (
            <div className="setting site" key={s.site}>
              <span className="site__tile" aria-hidden="true">
                {siteInitial(s.site)}
              </span>
              <div className="grow">
                <div className="setting__label">{s.site}</div>
                <div className="setting__hint">
                  {s.lastSeen
                    ? tn('profile.sites.cookiesVisited', s.cookieCount, { when: relativeTime(s.lastSeen, lang, { t }) })
                    : tn('profile.sites.cookies', s.cookieCount)}
                </div>
              </div>
            </div>
          ))
        )}
      </div>
    </section>
  )
}

function Fingerprint({ d, running, onNew }: { d: Detail; running: boolean; onNew: () => void }) {
  const { t } = useI18n()
  const p = d.persona
  return (
    <section aria-labelledby="s-fp">
      <h2 className="section__title" id="s-fp">
        {t('profile.fp.title')}
      </h2>
      <div className="list">
        <div className="setting setting--top" style={{ display: 'block' }}>
          <p className="setting__hint" style={{ marginTop: 0, marginBottom: 14 }}>
            {fingerprintIntro(p, d.name, t)}
          </p>
          {p.deviceNote && (
            <p className="notice notice--info fp__note" role="note">
              <Info aria-hidden="true" />
              {deviceNote(p.deviceNote, t)}
            </p>
          )}
          <dl className="fp" aria-label={t('profile.fp.label')}>
            <div>
              <dt>{t('profile.fp.device')}</dt>
              <dd title={p.deviceOrigin === 'generated' ? t('profile.fp.generatedNote') : undefined}>
                {deviceLine(p, t)}
              </dd>
            </div>
            <div>
              <dt>{t('profile.fp.system')}</dt>
              <dd>{p.os}</dd>
            </div>
            <div>
              <dt>{t('profile.fp.browser')}</dt>
              <dd className="tnum" title={p.browserVersion ? t('profile.fp.engine', { version: p.browserVersion }) : undefined}>
                {browserLabel(p)}
              </dd>
            </div>
            <div>
              <dt>{t('profile.fp.screen')}</dt>
              <dd className="tnum">{p.screen ? p.screen.replace('x', ' x ') : t('profile.fp.unknown')}</dd>
            </div>
            <div>
              <dt>{t('profile.fp.language')}</dt>
              <dd>{p.language ?? t('profile.fp.unknown')}</dd>
            </div>
            <div>
              <dt>{t('profile.fp.timezone')}</dt>
              <dd>{p.timezone ?? t('profile.fp.unknown')}</dd>
            </div>
            <div>
              <dt>{t('profile.fp.cores')}</dt>
              <dd className="tnum">{p.hardwareConcurrency}</dd>
            </div>
            <div>
              <dt>{t('profile.fp.memory')}</dt>
              <dd className="tnum">{p.deviceMemoryGb ? t('profile.fp.memoryGb', { gb: p.deviceMemoryGb }) : t('profile.fp.unknown')}</dd>
            </div>
            <div className="fp__wide">
              <dt>{t('profile.fp.graphics')}</dt>
              <dd>{p.gpu ?? t('profile.fp.graphicsOwn')}</dd>
            </div>
            <div className="fp__wide">
              <dt>{t('profile.fp.geo')}</dt>
              <dd>{geoSourceLine(p, t)}</dd>
            </div>
          </dl>
        </div>
        <div className="setting">
          <div className="grow">
            <div className="setting__label">{t('profile.fp.new')}</div>
            <div className="setting__hint">
              {running ? t('profile.fp.closeFirst') : t(p.device === 'Same as this computer' ? 'profile.fp.newHintHost' : 'profile.fp.newHint', { name: d.name })}
            </div>
          </div>
          <button className="bw-btn bw-btn--secondary bw-btn--sm" disabled={running} onClick={onNew}>
            {t('profile.fp.new')}
          </button>
        </div>
      </div>
    </section>
  )
}

function Proxy({ d, onSaved }: { d: Detail; onSaved: (d: Detail) => void }) {
  const { toast } = useApp()
  const { t } = useI18n()
  const [f, setF] = useState<ProxyForm>(() => proxyForm(d.proxy))
  const [errors, setErrors] = useState<Partial<Record<ProxyField, string>>>({})
  const [saving, setSaving] = useState(false)
  const [saveErr, setSaveErr] = useState<string | null>(null)
  const [testing, setTesting] = useState(false)
  const [tested, setTested] = useState<(ProxyTestResult & { proxy: TestedProxy }) | { status: 'error'; message: string } | null>(null)
  useEffect(() => setF(proxyForm(d.proxy)), [d.proxy])

  const saved = proxyForm(d.proxy)
  const dirty = JSON.stringify(f) !== JSON.stringify(saved)
  const set = (p: Partial<ProxyForm>) => {
    setF((x) => ({ ...x, ...p }))
    setErrors({})
    setSaveErr(null)
    setTested(null)
  }
  const test = async () => {
    const r = proxyInput(f, t)
    if (!r.ok) return setErrors(r.errors)
    if (!r.input) return
    setTesting(true)
    setTested(null)
    try {
      const input = r.input
      setTested({ ...(await api.identityTestProxy(d.id, input)), proxy: input })
    } catch (x) {
      setTested({ status: 'error', message: errorText(x) })
    } finally {
      setTesting(false)
    }
  }
  const save = async (e: React.FormEvent) => {
    e.preventDefault()
    const r = proxyInput(f, t)
    if (!r.ok) return setErrors(r.errors)
    setSaving(true)
    try {
      onSaved(await api.identitySetProxy(d.id, r.input))
      toast({ tone: 'success', title: r.input ? t('profile.proxy.saved') : t('profile.proxy.removed'), body: t('profile.proxy.savedBody', { name: d.name }) })
    } catch (x) {
      // shown next to the form, so the person can change the settings and try again
      setSaveErr(errorText(x))
    } finally {
      setSaving(false)
    }
  }

  return (
    <section aria-labelledby="s-proxy">
      <h2 className="section__title" id="s-proxy">
        {t('profile.proxy.title')}
      </h2>
      <form className="list" onSubmit={save} noValidate>
        <div className="setting">
          <div className="grow">
            <div className="setting__label" id="proxy-kind">
              {t('profile.proxy.connection')}
            </div>
            <div className="setting__hint">{t('profile.proxy.hint')}</div>
          </div>
          <ProxyModeTabs form={f} labelledBy="proxy-kind" onChange={set} />
        </div>
        {f.mode !== 'none' && (
          <div className="setting setting--top proxy">
            <ProxyFields idPrefix="proxy" form={f} errors={errors} saved={d.proxy} onChange={set} />
            <div className="proxy__test">
              <button type="button" className="bw-btn bw-btn--secondary bw-btn--sm" onClick={test} aria-busy={testing || undefined} disabled={testing}>
                {testing ? t('profile.proxy.testing') : t('profile.proxy.test')}
              </button>
              <span role="status" className="proxy__test-line">
                {tested?.status === 'ok' && (
                  <span className="proxy__test-ok">
                    <CircleCheck size={14} aria-hidden="true" />
                    {proxyTestLine(tested, t)}
                  </span>
                )}
                {(tested?.status === 'failed' || tested?.status === 'error') && (
                  <span className="bw-field__error">
                    <CircleAlert size={14} aria-hidden="true" />
                    {tested.status === 'failed' ? proxyTestLine(tested, t, tested.proxy) : tested.message}
                  </span>
                )}
              </span>
            </div>
          </div>
        )}
        {(dirty || saving) && (
          <div className="setting proxy__save">
            {saveErr ? (
              <span className="grow bw-field__error" role="alert">
                <CircleAlert size={14} />
                {saveErr}
              </span>
            ) : (
              <span className="grow muted">{t('profile.proxy.applies', { name: d.name })}</span>
            )}
            <button type="button" className="bw-btn bw-btn--ghost bw-btn--sm" onClick={() => set(saved)} disabled={saving}>
              {t('common.cancel')}
            </button>
            <button className="bw-btn bw-btn--primary bw-btn--sm" aria-busy={saving || undefined} disabled={saving}>
              {t('profile.proxy.save')}
            </button>
          </div>
        )}
      </form>
    </section>
  )
}

function StartPage({ d, onSaved }: { d: Detail; onSaved: (d: Detail) => void }) {
  const { toast } = useApp()
  const { t } = useI18n()
  const [url, setUrl] = useState(d.startUrl ?? '')
  const [err, setErr] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  useEffect(() => setUrl(d.startUrl ?? ''), [d.startUrl])
  const dirty = url.trim() !== (d.startUrl ?? '')
  const save = async (e: React.FormEvent) => {
    e.preventDefault()
    setSaving(true)
    setErr(null)
    try {
      onSaved(await api.identitySetStartUrl(d.id, url.trim() || null))
      toast({ tone: 'success', title: url.trim() ? t('profile.start.saved') : t('profile.start.removed') })
    } catch (x) {
      setErr(errorText(x))
    } finally {
      setSaving(false)
    }
  }
  return (
    <section aria-labelledby="s-start">
      <h2 className="section__title" id="s-start">
        {t('profile.start.title')}
      </h2>
      <form className="list" onSubmit={save} noValidate>
        <div className="setting setting--top">
          <label className="bw-field grow">
            <span className="setting__label">{t('profile.start.label')}</span>
            <span className="setting__hint" style={{ marginBottom: 8 }}>
              {t('profile.start.hint')}
            </span>
            <input
              className="bw-input"
              value={url}
              placeholder="https://" // i18n-ignore
              spellCheck={false}
              autoComplete="off"
              aria-invalid={err ? 'true' : undefined}
              aria-describedby={err ? 'start-err' : undefined}
              onChange={(e) => {
                setUrl(e.target.value)
                setErr(null)
              }}
            />
            {err && (
              <span className="bw-field__error" id="start-err">
                <CircleAlert size={14} />
                {err}
              </span>
            )}
          </label>
          {dirty && (
            <button className="bw-btn bw-btn--primary bw-btn--sm start__save" aria-busy={saving || undefined} disabled={saving}>
              {t('common.save')}
            </button>
          )}
        </div>
      </form>
    </section>
  )
}

function Groups({ d, onSaved }: { d: Detail; onSaved: (d: Detail) => void }) {
  const { identities } = useApp()
  const { t } = useI18n()
  const [name, setName] = useState('')
  const [err, setErr] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const known = allGroups(identities).filter((g) => !d.groups.some((x) => x.toLowerCase() === g.toLowerCase()))
  const save = async (groups: string[]) => {
    setSaving(true)
    setErr(null)
    try {
      onSaved(await api.identitySetGroups(d.id, groups))
      return true
    } catch (x) {
      setErr(errorText(x))
      return false
    } finally {
      setSaving(false)
    }
  }
  const add = async (e: React.FormEvent) => {
    e.preventDefault()
    const n = name.trim()
    if (!n) return
    if (d.groups.some((g) => g.toLowerCase() === n.toLowerCase())) {
      setName('')
      return
    }
    if (await save([...d.groups, n])) setName('')
  }
  return (
    <section aria-labelledby="s-groups">
      <h2 className="section__title" id="s-groups">
        {t('profile.groups.title')}
      </h2>
      <div className="list">
        <div className="setting setting--top">
          <div className="grow">
            <div className="setting__label">{t('profile.groups.label')}</div>
            <div className="setting__hint" style={{ marginBottom: 8 }}>
              {t('profile.groups.hint')}
            </div>
            <div className="groups-edit">
              {d.groups.length === 0 && <span className="muted">{t('profile.groups.none')}</span>}
              {d.groups.map((g) => (
                <span key={g} className="group-tag">
                  {g}
                  <button
                    type="button"
                    aria-label={t('profile.groups.remove', { name: d.name, group: g })}
                    disabled={saving}
                    onClick={() => void save(d.groups.filter((x) => x !== g))}
                  >
                    <X />
                  </button>
                </span>
              ))}
              <form onSubmit={add} noValidate>
                <input
                  className="bw-input"
                  value={name}
                  placeholder={t('profile.groups.add.placeholder')}
                  aria-label={t('profile.groups.add.label', { name: d.name })}
                  list="known-groups"
                  maxLength={40}
                  autoComplete="off"
                  aria-invalid={err ? 'true' : undefined}
                  aria-describedby={err ? 'groups-err' : undefined}
                  onChange={(e) => {
                    setName(e.target.value)
                    setErr(null)
                  }}
                />
                <datalist id="known-groups">
                  {known.map((g) => (
                    <option key={g} value={g} />
                  ))}
                </datalist>
                <button className="bw-btn bw-btn--secondary bw-btn--sm" disabled={!name.trim() || saving} aria-busy={saving || undefined}>
                  <Plus />
                  {t('profile.groups.add')}
                </button>
              </form>
            </div>
            {err && (
              <span className="bw-field__error" id="groups-err" role="alert">
                <CircleAlert size={14} />
                {err}
              </span>
            )}
          </div>
        </div>
      </div>
    </section>
  )
}

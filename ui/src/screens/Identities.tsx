import { DeleteCloudCopy, SyncBadge } from '../components/ProfileSync'
import { useMemo, useState } from 'react'
import { AppWindow, CircleAlert, Download, Ellipsis, Pencil, Plus, Search, SlidersHorizontal, Trash2 } from 'lucide-react'
import { api, errorText, isSignInCancel, type IdentityView } from '../bridge'
import { SleepingBurrow } from '../components/brand'
import { CloudProfiles } from '../components/CloudProfiles'
import { NewProfileDialog } from '../components/NewProfileDialog'
import { Avatar, Dialog, Menu, Skeleton, StatusPill } from '../components/ui'
import { allGroups, inGroup } from '../lib/scope'
import { useI18n } from '../i18n'
import { formatNumber, relativeTime } from '../i18n/format'
import { importToast } from '../lib/importProfiles'
import { PAGE, byRecent, matchesProfile } from '../lib/profileList'
import { useApp } from '../store'
import { RunningBrowsers } from './Browsers'

export function Identities({ onOpenIdentity }: { onOpenIdentity: (id: string) => void }) {
  const { identities, identitiesError, reloadIdentities, setIdentities, toast, waitForEngine } = useApp()
  const { lang, t, tn } = useI18n()
  const [creating, setCreating] = useState(false)
  const [importing, setImporting] = useState(false)
  const [renaming, setRenaming] = useState<string | null>(null)
  const [deleting, setDeleting] = useState<IdentityView | null>(null)
  const [filter, setFilter] = useState<string | null>(null)

  const empty = identities !== null && identities.length === 0
  const groups = allGroups(identities)
  const group = filter && groups.find((g) => g.toLowerCase() === filter.toLowerCase())
  const [query, setQuery] = useState('')
  const [limit, setLimit] = useState(PAGE)
  const matches = useMemo(() => {
    const inFilter = identities && group ? inGroup(identities, group) : (identities ?? [])
    return byRecent(inFilter.filter((i) => matchesProfile(i, query)))
  }, [identities, group, query])
  const shown = matches.slice(0, limit)
  const many = (identities?.length ?? 0) > 8
  const importFiles = async () => {
    if (importing) return
    setImporting(true)
    try {
      const paths = await api.pickProfileFiles()
      if (paths.length === 0) return
      const report = await api.identitiesImport(paths)
      setIdentities(report.identities)
      toast(importToast(report, t, tn))
    } catch (e) {
      toast({ tone: 'error', title: t('profiles.import.failed'), body: errorText(e) })
    } finally {
      setImporting(false)
    }
  }
  const openBrowser = (i: IdentityView) => {
    if (waitForEngine()) return
    api.browserOpen(i.id).catch((e) => !isSignInCancel(e) && toast({ tone: 'error', title: t('profiles.openFailed', { name: i.name }), body: errorText(e) }))
  }

  return (
    <div className="scroll">
      <div className="page page--wide">
        <div className="page__head">
          <div className="grow">
            <h1 className="page__title">{t('profiles.title')}</h1>
            <p className="page__lead">{t('profiles.lead')}</p>
          </div>
          {!empty && identities && (
            <button className="bw-btn bw-btn--ghost" onClick={importFiles} disabled={importing} aria-busy={importing}>
              <Download />
              {t('profiles.import')}
            </button>
          )}
          {!empty && identities && (
            <button className="bw-btn bw-btn--secondary" onClick={() => setCreating(true)} disabled={creating}>
              <Plus />
              {t('profiles.new')}
            </button>
          )}
        </div>

        <RunningBrowsers onOpenIdentity={onOpenIdentity} />

        {identities && !empty && (
          <div className="profiles__bar">
            <h2 className="section__title profiles__title grow">
              {t('profiles.all')} <span className="muted profiles__count">{formatNumber(identities.length, lang)}</span>
            </h2>
            {many && (
              <label className="search">
                <Search aria-hidden="true" />
                <span className="sr-only">{t('profiles.find.label')}</span>
                <input
                  className="bw-input"
                  type="search"
                  placeholder={t('profiles.find.placeholder')}
                  value={query}
                  onChange={(e) => {
                    setQuery(e.target.value)
                    setLimit(PAGE)
                  }}
                />
              </label>
            )}
          </div>
        )}

        {identitiesError && (
          <div className="err-panel" role="alert">
            <div className="err-panel__title">
              <CircleAlert />
              {t('profiles.loadFailed')}
            </div>
            <p>{identitiesError}</p>
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={reloadIdentities}>
              {t('common.tryAgain')}
            </button>
          </div>
        )}

        {!identities && !identitiesError && (
          <div className="list" aria-busy="true" aria-label={t('profiles.loading')}>
            {[0, 1, 2].map((i) => (
              <div className="list__row" key={i}>
                <span className="skeleton" style={{ width: 40, height: 43, borderRadius: '999px 999px 10px 10px' }} />
                <div className="grow stack" style={{ gap: 8 }}>
                  <Skeleton w={110} h={13} />
                  <Skeleton w={180} h={11} />
                </div>
                <Skeleton w={84} h={22} />
              </div>
            ))}
          </div>
        )}

        {empty && (
          <div className="bw-empty">
            <SleepingBurrow className="bw-empty__art" />
            <div className="bw-empty__title">{t('profiles.empty.title')}</div>
            <p className="bw-empty__text">{t('profiles.empty.text')}</p>
            <button className="bw-btn bw-btn--primary" onClick={() => setCreating(true)}>
              <Plus />
              {t('profiles.new')}
            </button>
            <button className="bw-btn bw-btn--ghost" onClick={importFiles} disabled={importing} aria-busy={importing}>
              <Download />
              {t('profiles.import')}
            </button>
          </div>
        )}

        {identities && !empty && groups.length > 0 && (
          <div className="chips group-filter" role="group" aria-label={t('profiles.groupFilter.label')}>
            <button
              className="chip"
              aria-pressed={!group}
              onClick={() => {
                setFilter(null)
                setLimit(PAGE)
              }}
            >
              {t('profiles.groupFilter.all')}
            </button>
            {groups.map((g) => (
              <button
                key={g}
                className="chip"
                aria-pressed={group === g}
                onClick={() => {
                  setFilter(g)
                  setLimit(PAGE)
                }}
              >
                {g}
              </button>
            ))}
          </div>
        )}

        {identities && !empty && (
          <div className="list">
            {matches.length === 0 && <div className="list__row list__none">{t('profiles.noMatch', { query: query.trim() })}</div>}
            {shown.map((i) => (
              <div className="list__row" key={i.id}>
                <Avatar name={i.name} tone={i.tone} />
                {renaming === i.id ? (
                  <RenameForm
                    identity={i}
                    onDone={(l) => {
                      if (l) setIdentities(l)
                      setRenaming(null)
                    }}
                  />
                ) : (
                  <div className="grow">
                    <button className="link-btn list__name" onClick={() => onOpenIdentity(i.id)}>
                      {i.name}
                    </button>
                    {!!i.groups?.length && (
                      <span className="group-tags" aria-label={t('profiles.groups.label', { groups: i.groups.join(', ') })}>
                        {i.groups.map((g) => (
                          <span key={g} className="group-tag">
                            {g}
                          </span>
                        ))}
                      </span>
                    )}
                    <div className="list__meta">
                      {i.sync === 'conflict'
                        ? t('profiles.meta.conflict')
                        : i.status === 'needs'
                        ? i.agent
                          ? t('profiles.meta.needs', { agent: i.agent })
                          : t('profiles.meta.needsAgent')
                        : i.status === 'working'
                          ? i.agent
                            ? t('profiles.meta.working', { agent: i.agent })
                            : t('profiles.meta.workingAgent')
                          : i.status === 'stopped'
                            ? t('profiles.meta.stopped')
                            : i.lastUsedAt
                              ? t('profiles.meta.lastUsed', { when: relativeTime(i.lastUsedAt, lang, { t }) })
                              : t('profiles.meta.neverUsed')}
                      <SyncBadge state={i.sync} />
                    </div>
                  </div>
                )}
                {/* a profile without a browser has nothing tucked away: the Open browser button says it */}
                {(i.status !== 'idle' || i.running || i.sessionId) && <StatusPill status={i.status} />}
                {!i.running && !i.sessionId && renaming !== i.id && (
                  <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={() => openBrowser(i)}>
                    <AppWindow />
                    {t('profiles.openBrowser')}
                  </button>
                )}
                <Menu
                  label={t('profiles.actions.label', { name: i.name })}
                  align="right"
                  trigger={({ open, toggle, ref }) => (
                    <button ref={ref} className="bw-btn bw-btn--ghost bw-btn--icon bw-btn--sm" aria-label={t('profiles.more.label', { name: i.name })} aria-haspopup="menu" aria-expanded={open} onClick={toggle}>
                      <Ellipsis />
                    </button>
                  )}
                >
                  {(close) => (
                    <>
                      <button
                        role="menuitem"
                        className="pop__item"
                        onClick={() => {
                          close()
                          onOpenIdentity(i.id)
                        }}
                      >
                        <SlidersHorizontal size={16} />
                        {t('profiles.menu.details')}
                      </button>
                      <div className="pop__sep" role="separator" />
                      <button
                        role="menuitem"
                        className="pop__item"
                        onClick={() => {
                          close()
                          setRenaming(i.id)
                        }}
                      >
                        <Pencil size={16} />
                        {t('profiles.menu.rename')}
                      </button>
                      <button
                        role="menuitem"
                        className="pop__item pop__item--danger"
                        onClick={() => {
                          close()
                          setDeleting(i)
                        }}
                      >
                        <Trash2 size={16} />
                        {t('profiles.delete')}
                      </button>
                    </>
                  )}
                </Menu>
              </div>
            ))}
          </div>
        )}
        {matches.length > shown.length && (
          <div className="list-more">
            <span className="muted">
              {t(many ? 'profiles.showing.search' : 'profiles.showing', { shown: formatNumber(shown.length, lang), total: formatNumber(matches.length, lang) })}
            </span>
            <button className="bw-btn bw-btn--secondary bw-btn--sm" onClick={() => setLimit((n) => n + PAGE)}>
              {tn('profiles.showMore', Math.min(PAGE, matches.length - shown.length))}
            </button>
          </div>
        )}
        {identities && <CloudProfiles />}
      </div>
      {creating && (
        <NewProfileDialog
          knownGroups={groups}
          onClose={() => setCreating(false)}
          onCreated={(l, name) => {
            setIdentities(l)
            setCreating(false)
            toast({ tone: 'success', title: t('profiles.created', { name }), body: t('profiles.created.body') })
          }}
        />
      )}
      {deleting && (
        <DeleteDialog
          identity={deleting}
          onClose={() => setDeleting(null)}
          onDeleted={(l) => {
            setIdentities(l)
            toast({ tone: 'success', title: t('profiles.deleted', { name: deleting.name }) })
            setDeleting(null)
          }}
        />
      )}
    </div>
  )
}

function RenameForm({ identity, onDone }: { identity: IdentityView; onDone: (l?: IdentityView[]) => void }) {
  const { t } = useI18n()
  const [name, setName] = useState(identity.name)
  const [err, setErr] = useState<string | null>(null)
  const submit = async (e: React.FormEvent) => {
    e.preventDefault()
    if (name.trim() === identity.name) return onDone()
    try {
      onDone(await api.renameIdentity(identity.id, name))
    } catch (x) {
      setErr(errorText(x))
    }
  }
  return (
    <form className="rename grow" onSubmit={submit} onKeyDown={(e) => e.key === 'Escape' && onDone()}>
      <div className="stack" style={{ gap: 4, flex: 1 }}>
        <input
          className="bw-input"
          autoFocus
          aria-label={t('profiles.rename.label', { name: identity.name })}
          value={name}
          aria-invalid={err ? 'true' : undefined}
          onChange={(e) => setName(e.target.value)}
        />
        {err && <span className="bw-field__error">{err}</span>}
      </div>
      <button className="bw-btn bw-btn--primary bw-btn--sm">{t('common.save')}</button>
      <button type="button" className="bw-btn bw-btn--ghost bw-btn--sm" onClick={() => onDone()}>
        {t('common.cancel')}
      </button>
    </form>
  )
}

function DeleteDialog({ identity, onClose, onDeleted }: { identity: IdentityView; onClose: () => void; onDeleted: (l: IdentityView[]) => void }) {
  const { t } = useI18n()
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [cloudCopy, setCloudCopy] = useState(false)
  const synced = !!identity.sync && identity.sync !== 'off'
  const go = async () => {
    setBusy(true)
    try {
      onDeleted(await api.deleteIdentity(identity.id, synced && cloudCopy))
    } catch (x) {
      setErr(errorText(x))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog label={t('profiles.delete.label', { name: identity.name })} onClose={onClose} size="sm">
      <h2 className="dialog__title">{t('profiles.delete.title', { name: identity.name })}</h2>
      <p className="dialog__text">{t('profiles.delete.text', { name: identity.name })}</p>
      {synced && <DeleteCloudCopy on={cloudCopy} onChange={setCloudCopy} />}
      {err && (
        <p className="bw-field__error" role="alert" style={{ marginTop: 12 }}>
          <CircleAlert size={14} />
          {err}
        </p>
      )}
      <div className="dialog__actions">
        <button className="bw-btn bw-btn--ghost" onClick={onClose} data-autofocus>
          {t('common.keepIt')}
        </button>
        <button className="bw-btn bw-btn--danger" onClick={go} aria-busy={busy || undefined}>
          {t('profiles.delete')}
        </button>
      </div>
    </Dialog>
  )
}

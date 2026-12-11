import { useEffect, useState } from 'react'
import { Check, ChevronDown, CircleAlert, Plus } from 'lucide-react'
import { api, errorText, type Device, type IdentityView } from '../bridge'
import type { ProxyForm } from '../lib/browsers'
import { ALWAYS_OFFERED, deviceOptions, emptyNewProfile, newProfileInput, type NewProfileField, type NewProfileForm } from '../lib/newProfile'
import { useI18n } from '../i18n'
import { ProxyFields, ProxyModeTabs } from './proxy'
import { Dialog } from './ui'

/**
 * "New profile": name, device and proxy up front; start page and groups under "More options".
 * Everything is created in one step, or nothing is.
 */
export function NewProfileDialog({
  knownGroups,
  onClose,
  onCreated,
  initialMore = false,
  initialChoices = ALWAYS_OFFERED,
}: {
  knownGroups: string[]
  onClose: () => void
  onCreated: (l: IdentityView[], name: string) => void
  initialMore?: boolean
  /** Devices to offer before Burrowser has said which ones the engine can present. */
  initialChoices?: Device[]
}) {
  const { t } = useI18n()
  const [f, setF] = useState<NewProfileForm>(emptyNewProfile)
  const [choices, setChoices] = useState<Device[]>(initialChoices)
  useEffect(() => {
    let live = true
    api.deviceChoices().then(
      (c) => {
        if (!live) return
        setChoices(c)
        // a device the engine can no longer present falls back to this computer
        setF((x) => (c.includes(x.device) ? x : { ...x, device: 'host' }))
      },
      () => {},
    )
    return () => {
      live = false
    }
  }, [])
  const [more, setMore] = useState(initialMore)
  const [errors, setErrors] = useState<Partial<Record<NewProfileField, string>>>({})
  const [err, setErr] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [group, setGroup] = useState('')

  const set = (p: Partial<NewProfileForm>) => {
    setF((x) => ({ ...x, ...p }))
    setErrors({})
    setErr(null)
  }
  const setProxy = (p: Partial<ProxyForm>) => set({ proxy: { ...f.proxy, ...p } })
  const hasGroup = (g: string) => f.groups.some((x) => x.toLowerCase() === g.toLowerCase())
  const toggleGroup = (g: string) => set({ groups: hasGroup(g) ? f.groups.filter((x) => x.toLowerCase() !== g.toLowerCase()) : [...f.groups, g] })
  const addGroup = () => {
    const g = group.trim()
    if (g && !hasGroup(g)) set({ groups: [...f.groups, g] })
    setGroup('')
  }
  const chips = [...knownGroups, ...f.groups.filter((g) => !knownGroups.some((k) => k.toLowerCase() === g.toLowerCase()))]

  const submit = async (e: React.FormEvent) => {
    e.preventDefault()
    const r = newProfileInput(f, t)
    if (!r.ok) {
      setErrors(r.errors)
      if (r.errors.startUrl) setMore(true)
      return
    }
    setBusy(true)
    setErr(null)
    try {
      onCreated(await api.createIdentity(r.profile), r.profile.name)
    } catch (x) {
      setErr(errorText(x))
    } finally {
      setBusy(false)
    }
  }

  const fieldError = (k: NewProfileField, id: string) =>
    errors[k] && (
      <span className="bw-field__error" id={id}>
        <CircleAlert size={14} />
        {errors[k]}
      </span>
    )

  return (
    <Dialog label={t('profiles.new')} onClose={onClose}>
      <form className="task-form new-profile" onSubmit={submit} noValidate>
        <div>
          <h2 className="dialog__title">{t('profiles.new')}</h2>
          <p className="dialog__text">{t('newProfile.lead')}</p>
        </div>

        <div className="task-form__pair">
          <label className="bw-field">
            <span className="bw-label">{t('common.name')}</span>
            <input
              className="bw-input"
              data-autofocus
              placeholder={t('newProfile.name.placeholder')}
              value={f.name}
              maxLength={64}
              aria-invalid={errors.name ? 'true' : undefined}
              aria-describedby={errors.name ? 'np-name-err' : undefined}
              onChange={(e) => set({ name: e.target.value })}
            />
            {fieldError('name', 'np-name-err')}
          </label>
          <label className="bw-field">
            <span className="bw-label">{t('profile.fp.device')}</span>
            <select className="bw-input" value={f.device} onChange={(e) => set({ device: e.target.value as Device })}>
              {deviceOptions(choices, t).map((d) => (
                <option key={d.id} value={d.id}>
                  {d.label}
                </option>
              ))}
            </select>
          </label>
        </div>

        <div className="bw-field new-profile__proxy">
          <span className="bw-label" id="np-proxy-kind">
            {t('profile.proxy.title')}
          </span>
          <ProxyModeTabs form={f.proxy} labelledBy="np-proxy-kind" onChange={setProxy} />
          <span className="bw-hint">{t('newProfile.proxy.hint')}</span>
        </div>
        {f.proxy.mode !== 'none' && (
          <div className="proxy">
            <ProxyFields idPrefix="np-proxy" form={f.proxy} errors={errors} onChange={setProxy} />
          </div>
        )}

        <button type="button" className="new-profile__more" aria-expanded={more} aria-controls="np-more" onClick={() => setMore(!more)}>
          <ChevronDown className="chev" aria-hidden="true" />
          {t('newProfile.more')}
        </button>
        {more && (
          <div className="task-form" id="np-more">
            <div className="bw-field">
              <label className="bw-label" htmlFor="np-start">
                {t('profile.start.title')}
              </label>
              <input
                id="np-start"
                className="bw-input"
                value={f.startUrl}
                placeholder="https://" // i18n-ignore
                spellCheck={false}
                autoComplete="off"
                aria-invalid={errors.startUrl ? 'true' : undefined}
                aria-describedby={errors.startUrl ? 'np-start-err' : 'np-start-hint'}
                onChange={(e) => set({ startUrl: e.target.value })}
              />
              {errors.startUrl ? (
                fieldError('startUrl', 'np-start-err')
              ) : (
                <span className="bw-hint" id="np-start-hint">
                  {t('newProfile.start.hint')}
                </span>
              )}
            </div>
            <div className="bw-field">
              <span className="bw-label" id="np-groups">
                {t('profile.groups.title')}
              </span>
              <div className="task-form__ids" role="group" aria-labelledby="np-groups">
                {chips.map((g) => (
                  <button type="button" key={g} className="task-chip" role="checkbox" aria-checked={hasGroup(g)} onClick={() => toggleGroup(g)}>
                    {g}
                    {hasGroup(g) && <Check />}
                  </button>
                ))}
                <span className="new-profile__add-group">
                  <input
                    className="bw-input"
                    value={group}
                    placeholder={t('newProfile.group.placeholder')}
                    aria-label={t('newProfile.group.label')}
                    maxLength={40}
                    autoComplete="off"
                    onChange={(e) => setGroup(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault()
                        addGroup()
                      }
                    }}
                  />
                  <button type="button" className="bw-btn bw-btn--secondary bw-btn--sm" disabled={!group.trim()} onClick={addGroup}>
                    <Plus />
                    {t('profile.groups.add')}
                  </button>
                </span>
              </div>
              <span className="bw-hint">{t('profile.groups.hint')}</span>
            </div>
          </div>
        )}

        {err && (
          <p className="bw-field__error" role="alert">
            <CircleAlert size={14} />
            {err}
          </p>
        )}
        <div className="dialog__actions">
          <button type="button" className="bw-btn bw-btn--ghost" onClick={onClose}>
            {t('common.cancel')}
          </button>
          <button type="submit" className="bw-btn bw-btn--primary" aria-busy={busy || undefined} disabled={busy}>
            {t('newProfile.create')}
          </button>
        </div>
      </form>
    </Dialog>
  )
}

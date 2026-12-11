import { tEn, type T } from '../i18n/core'
import type { Device, NewProfile } from '../bridge/types'
import { proxyForm, proxyInput, type ProxyField, type ProxyForm } from './browsers'

/** The "New profile" dialog's fields. */
export interface NewProfileForm {
  name: string
  device: Device
  proxy: ProxyForm
  startUrl: string
  groups: string[]
}

export type NewProfileField = 'name' | 'startUrl' | ProxyField

export const DEVICES: { id: Device; key: string }[] = [
  { id: 'host', key: 'newProfile.device.host' },
  { id: 'windows', key: 'newProfile.device.windows' },
  { id: 'mac', key: 'newProfile.device.mac' },
  { id: 'android', key: 'newProfile.device.android' },
]

/** Devices offered everywhere; Mac (only on a Mac) and Android (only on a capable engine) when Burrowser says so. */
export const ALWAYS_OFFERED: Device[] = ['host', 'windows']

/** The Device options to show, in the usual order, for the choices the engine offers. */
export function deviceOptions(choices: Device[], t: T = tEn): { id: Device; label: string }[] {
  return DEVICES.filter((d) => choices.includes(d.id)).map((d) => ({ id: d.id, label: t(d.key) }))
}

export function emptyNewProfile(): NewProfileForm {
  return { name: '', device: 'host', proxy: proxyForm(null), startUrl: '', groups: [] }
}

/** Checks the whole form; returns the profile to create, or every problem by field. */
export function newProfileInput(f: NewProfileForm, t: T = tEn): { ok: true; profile: NewProfile } | { ok: false; errors: Partial<Record<NewProfileField, string>> } {
  const errors: Partial<Record<NewProfileField, string>> = {}
  const name = f.name.trim()
  if (!name) errors.name = t('newProfile.error.name')
  const proxy = proxyInput(f.proxy, t)
  if (!proxy.ok) Object.assign(errors, proxy.errors)
  const startUrl = f.startUrl.trim()
  if (startUrl && !/^https?:\/\/[^/\s]+/i.test(startUrl)) errors.startUrl = t('newProfile.error.startUrl')
  if (Object.keys(errors).length || !proxy.ok) return { ok: false, errors }
  return { ok: true, profile: { name, device: f.device, proxy: proxy.input, startUrl: startUrl || null, groups: f.groups } }
}

import { describe, expect, it } from 'vitest'
import { tEn } from '../i18n/core'
import { proxyForm } from './browsers'
import { ALWAYS_OFFERED, DEVICES, deviceOptions, emptyNewProfile, newProfileInput } from './newProfile'

describe('newProfileInput', () => {
  it('a name alone is a profile with default settings', () => {
    expect(newProfileInput({ ...emptyNewProfile(), name: '  Work ' })).toEqual({
      ok: true,
      profile: { name: 'Work', device: 'host', proxy: null, startUrl: null, groups: [] },
    })
  })

  it('sends the proxy, start page and groups together', () => {
    const f = {
      ...emptyNewProfile(),
      name: 'Shop',
      proxy: { ...proxyForm(null), mode: 'socks5' as const, host: 'p.example', port: '1080', username: 'me', password: 'pw' },
      startUrl: ' https://shop.example ',
      groups: ['Shopping'],
    }
    expect(newProfileInput(f)).toEqual({
      ok: true,
      profile: {
        name: 'Shop',
        device: 'host',
        proxy: { scheme: 'socks5', host: 'p.example', port: 1080, username: 'me', password: 'pw' },
        startUrl: 'https://shop.example',
        groups: ['Shopping'],
      },
    })
  })

  it('reports every problem at once, per field', () => {
    const f = {
      ...emptyNewProfile(),
      name: ' ',
      proxy: { ...proxyForm(null), mode: 'http' as const, host: '', port: '99999' },
      startUrl: 'example.com',
    }
    const r = newProfileInput(f)
    expect(r.ok).toBe(false)
    if (r.ok) return
    expect(Object.keys(r.errors).sort()).toEqual(['host', 'name', 'port', 'startUrl'])
    expect(r.errors.startUrl).toBe('Use a web address that starts with https:// or http://.')
  })
})

describe('device choices', () => {
  it('offers this computer (the default), a Windows PC, a Mac and an Android phone', () => {
    expect(emptyNewProfile().device).toBe('host')
    expect(DEVICES.map((d) => tEn(d.key))).toEqual(['Same as this computer', 'Windows PC', 'Mac', 'Android phone'])
    expect(deviceOptions(['host', 'windows', 'mac', 'android']).map((d) => d.id)).toEqual(['host', 'windows', 'mac', 'android'])
  })
  it('android_needs_capable_kernel: no Android phone unless the engine can present one', () => {
    expect(deviceOptions(ALWAYS_OFFERED).map((d) => d.id)).toEqual(['host', 'windows'])
    expect(deviceOptions(['android', 'host']).map((d) => d.id)).toEqual(['host', 'android'])
  })
  it('no Mac unless this computer is one', () => {
    expect(deviceOptions(['host', 'windows', 'android']).map((d) => d.label)).toEqual(['Same as this computer', 'Windows PC', 'Android phone'])
  })
  it('sends the chosen device', () => {
    const r = newProfileInput({ ...emptyNewProfile(), name: 'Phone', device: 'android' })
    expect(r.ok && r.profile.device).toBe('android')
  })
})

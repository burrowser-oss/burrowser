import { describe, expect, it } from 'vitest'
import { proxyInput } from './browsers'
import { parseProxyPaste } from './proxyPaste'

describe('parseProxyPaste', () => {
  it('reads a proxy URL with credentials', () => {
    expect(parseProxyPaste('socks5://me:pw@proxy.example.com:1080')).toEqual({
      mode: 'socks5',
      host: 'proxy.example.com',
      port: '1080',
      username: 'me',
      password: 'pw',
    })
    expect(parseProxyPaste('  https://me:pw@10.0.0.2:443/ ')).toMatchObject({ mode: 'https', host: '10.0.0.2', port: '443' })
    expect(parseProxyPaste('HTTP://me:pw@h:8080')).toMatchObject({ mode: 'http', host: 'h' })
  })

  it('keeps @ and : inside the password (the host follows the last @)', () => {
    expect(parseProxyPaste('http://me:p@ss:w0rd@h.example:3128')).toMatchObject({ username: 'me', password: 'p@ss:w0rd', host: 'h.example', port: '3128' })
    expect(parseProxyPaste('h.example:3128:me:p@ss:w0rd')).toMatchObject({ username: 'me', password: 'p@ss:w0rd' })
  })

  it('reads host:port:user:pass as http', () => {
    expect(parseProxyPaste('gate.example.net:7000:user-1:secret')).toEqual({
      mode: 'http',
      host: 'gate.example.net',
      port: '7000',
      username: 'user-1',
      password: 'secret',
    })
  })

  it('reads URLs and host:port without credentials, and user:pass@host:port', () => {
    expect(parseProxyPaste('socks5://h:1080')).toEqual({ mode: 'socks5', host: 'h', port: '1080', username: '', password: '' })
    expect(parseProxyPaste('h.example:8080')).toEqual({ mode: 'http', host: 'h.example', port: '8080', username: '', password: '' })
    expect(parseProxyPaste('me:pw@h.example:8080')).toMatchObject({ mode: 'http', username: 'me', password: 'pw', host: 'h.example' })
    expect(parseProxyPaste('socks5://me@h:1080')).toMatchObject({ username: 'me', password: '' })
  })

  it('reads bracketed IPv6 hosts', () => {
    expect(parseProxyPaste('socks5://me:pw@[2001:db8::1]:1080')).toMatchObject({ host: '2001:db8::1', port: '1080' })
    expect(parseProxyPaste('[::1]:8080:me:pw')).toMatchObject({ mode: 'http', host: '::1', port: '8080', username: 'me', password: 'pw' })
  })

  it('leaves anything else to the normal paste', () => {
    for (const s of [
      '',
      'proxy.example.com',
      'ftp://h:21',
      'socks4://h:1080',
      'http://h',
      'h:notaport',
      'h:8080:onlyuser',
      'http://h:8080/path',
      'two words:8080',
      'h:99999',
      'h:0',
    ])
      expect(parseProxyPaste(s), s).toBeNull()
  })

  it('percent-decodes the user name and password of a proxy URL', () => {
    expect(parseProxyPaste('socks5://us%65r:p%40ss%3Aw0rd%25@h.example:1080')).toMatchObject({ username: 'user', password: 'p@ss:w0rd%', host: 'h.example' })
    // the colon form is taken literally
    expect(parseProxyPaste('h.example:3128:me:p%40ss')).toMatchObject({ username: 'me', password: 'p%40ss' })
  })

  it('leaves a proxy URL with broken percent-encoding to the normal paste', () => {
    expect(parseProxyPaste('http://me:p%zzss@h:8080')).toBeNull()
    expect(parseProxyPaste('http://m%e:pw@h:8080')).toBeNull()
    expect(parseProxyPaste('http://me:%E0%A4%A@h:8080')).toBeNull()
  })

  it('a decoded character the engine cannot take gets the usual form error', () => {
    for (const [paste, field] of [
      ['http://me:p%20w@h:8080', 'password'],
      ['http://me:p%C3%A9@h:8080', 'password'],
      ['http://me:p%3Bw@h:8080', 'password'],
      ['http://m%3Ae:pw@h:8080', 'username'],
    ] as const) {
      const p = parseProxyPaste(paste)
      expect(p, paste).not.toBeNull()
      const r = proxyInput({ ...p!, clearPassword: false })
      expect(r.ok, paste).toBe(false)
      if (!r.ok) expect(r.errors[field], paste).toMatch(/English letters, digits and symbols/)
    }
  })
})

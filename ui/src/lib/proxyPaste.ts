import type { ProxyScheme } from '../bridge/types'

/** A pasted proxy, as strings for the proxy form. Empty user name and password mean none. */
export interface PastedProxy {
  mode: ProxyScheme
  host: string
  port: string
  username: string
  password: string
}

const SCHEMES: readonly string[] = ['http', 'https', 'socks5']

/**
 * Reads the two ways proxy providers hand out a proxy: `scheme://user:pass@host:port` (also
 * without credentials, and `user:pass@host:port` without a scheme) and `host:port:user:pass`
 * (also `host:port`). Without a scheme it is http. The password may contain `@` and `:`: the
 * host follows the last `@`, and in the colon form the password is everything after the third
 * `:`. In a URL with a scheme the user name and password are percent-decoded (`%40` is `@`), and
 * broken encoding is null; the other forms are taken literally. Anything else is null, so the
 * paste goes into the field as typed text. The proxy form then checks the values as typed.
 */
export function parseProxyPaste(text: string): PastedProxy | null {
  const s = text.trim()
  if (!s || /\s/.test(s)) return null
  const scheme = /^([a-z0-9]+):\/\//i.exec(s)
  if (scheme) {
    const mode = scheme[1].toLowerCase()
    if (!SCHEMES.includes(mode)) return null
    return withAuth(mode as ProxyScheme, s.slice(scheme[0].length).replace(/\/$/, ''), true)
  }
  return colonForm(s) ?? (s.includes('@') ? withAuth('http', s) : null)
}

/** `[user[:pass]@]host:port`; `decode` percent-decodes the user name and password. */
function withAuth(mode: ProxyScheme, rest: string, decode = false): PastedProxy | null {
  const at = rest.lastIndexOf('@')
  const hp = hostPort(rest.slice(at + 1))
  if (!hp) return null
  if (at < 0) return { mode, ...hp, username: '', password: '' }
  const auth = rest.slice(0, at)
  const colon = auth.indexOf(':')
  let username = colon < 0 ? auth : auth.slice(0, colon)
  let password = colon < 0 ? '' : auth.slice(colon + 1)
  if (decode) {
    try {
      username = decodeURIComponent(username)
      password = decodeURIComponent(password)
    } catch {
      return null
    }
  }
  if (!username) return null
  return { mode, ...hp, username, password }
}

/** `host:port` exactly, the host bracketed when it is IPv6. */
function hostPort(s: string): { host: string; port: string } | null {
  const m = /^\[([0-9a-f:.]+)\]:(\d{1,5})$/i.exec(s) ?? /^([^:/@[\]]+):(\d{1,5})$/.exec(s)
  if (!m || !validPort(m[2])) return null
  return { host: m[1], port: m[2] }
}

/** `host:port` or `host:port:user:pass`, as http. */
function colonForm(s: string): PastedProxy | null {
  let host: string
  let rest: string
  const v6 = /^\[([0-9a-f:.]+)\]:(.*)$/i.exec(s)
  if (v6) {
    host = v6[1]
    rest = v6[2]
  } else {
    const i = s.indexOf(':')
    if (i < 0) return null
    host = s.slice(0, i)
    rest = s.slice(i + 1)
    if (!host || /[/@[\]]/.test(host)) return null
  }
  const [port, ...auth] = rest.split(':')
  if (!/^\d{1,5}$/.test(port) || !validPort(port)) return null
  if (auth.length === 0) return { mode: 'http', host, port, username: '', password: '' }
  if (auth.length < 2 || !auth[0]) return null
  return { mode: 'http', host, port, username: auth[0], password: auth.slice(1).join(':') }
}

function validPort(p: string): boolean {
  const n = Number(p)
  return n >= 1 && n <= 65535
}

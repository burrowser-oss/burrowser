// Captures every screen and state from the mock bridge (no Tauri needed).
// Usage: pnpm ui:dev in one terminal, then: pnpm ui:shots [filter] [--lang <code>]
// --lang (or BW_LANG) picks the UI language and writes to screenshots/<code>/.
// BW_CHROMIUM is the path of a headless Chromium to use instead of playwright's own.
// BW_THEMES=light,dark and BW_SIZES=1280,900 limit the variants; BW_AUDIT=1 also writes audit.json.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..')
const base = process.env.BW_UI_URL ?? 'http://127.0.0.1:1420'
const args = process.argv.slice(2)
const langAt = args.indexOf('--lang')
const lang = langAt >= 0 ? args.splice(langAt, 2)[1] : process.env.BW_LANG
const filter = args[0]
const out = lang ? join(root, 'screenshots', lang) : join(root, 'screenshots')
mkdirSync(out, { recursive: true })
const themes = (process.env.BW_THEMES ?? 'light,dark').split(',')
const sizeFilter = process.env.BW_SIZES?.split(',')

const catalog = (code) => JSON.parse(readFileSync(join(root, 'locales', `${code}.json`), 'utf8'))
const en = catalog('en')
const target = lang && lang !== 'en' ? catalog(lang) : en
const fill = (text, vars = {}) => text.replace(/\{(\w+)\}/g, (m, k) => (k in vars ? vars[k] : m))
/** The UI text in the target language for an English text: reverse lookup in en.json, else the text itself. */
const L = (text) => {
  const key = Object.keys(en).find((k) => en[k] === text)
  return key ? (target[key] ?? text) : text
}
/** The target language's text for a key, with its placeholders filled. */
const K = (key, vars) => fill(target[key] ?? en[key], vars)
/** A regex matching the target language's text for a key, any value in the unfilled placeholders. */
const R = (key, vars) =>
  new RegExp(
    fill(target[key] ?? en[key], vars)
      .split(/\{\w+\}/)
      .map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
      .join('.*'),
  )

const wait = (ms) => new Promise((r) => setTimeout(r, ms))

// name, scenario, extra steps
const SHOTS = [
  ['loading', 'loading'],
  ['signin', 'signin'],
  ['signin-error', 'signin-error'],
  ['signin-link', 'signin-link', async (p) => { await p.getByRole('dialog').waitFor(); await wait(400) }],
  ['onboarding-connect', 'onboarding'],
  ['onboarding-connect-preview', 'onboarding', async (p) => {
    await p.getByRole('button', { name: K('agents.connect', { name: 'Claude Code' }) }).click()
    await p.getByRole('dialog').getByText(L('Run this command')).waitFor()
  }],
  ['onboarding-none', 'onboarding-none'],
  ['onboarding-identity', 'onboarding', async (p) => {
    await p.getByRole('button', { name: K('onboarding.continue') }).click()
    await p.getByRole('button', { name: K('onboarding.suggest.work'), exact: true }).click()
  }],
  ['onboarding-ready', 'onboarding', async (p) => {
    await p.getByRole('button', { name: K('onboarding.continue') }).click()
    await p.getByRole('button', { name: K('onboarding.suggest.work'), exact: true }).click()
    await p.getByRole('button', { name: L('Create profile') }).click()
    await p.getByText(L('Burrowser stays in its burrow')).waitFor()
  }],
  ['chat-empty', 'chat-empty'],
  ['chat-running', 'chat-running', async (p) => { await p.getByText(R('tool.click.line')).last().waitFor(); await wait(300) }],
  ['chat-handoff', 'chat', async (p) => { await p.getByRole('region', { name: K('handoff.banner.label') }).waitFor(); await wait(900) }],
  ['chat-handoff-opened', 'chat', async (p) => {
    await p.locator('.handoff-banner__actions button').click() // the label comes from Rust (English in the mock)
    await p.getByRole('region', { name: K('handoff.banner.label') }).getByRole('button', { name: L('Hand back to agent') }).waitFor()
    await wait(400)
  }],
  ['chat-handoff-card', 'chat', async (p) => {
    await p.getByRole('region', { name: K('handoff.banner.label') }).waitFor()
    await p.locator('.handoff-banner__title').click()
    await p.getByRole('dialog').waitFor()
    await wait(700)
  }],
  ['chat-done', 'chat-done', async (p) => { await p.getByText(R('chat.finishedIn')).waitFor({ timeout: 15000 }); await wait(400) }],
  ['chat-handed-back', 'chat', async (p) => {
    await p.locator('.handoff-banner__actions button').click() // the label comes from Rust (English in the mock)
    await p.getByRole('region', { name: K('handoff.banner.label') }).getByRole('button', { name: L('Hand back to agent') }).click()
    await p.getByText(/Handed back to/) // a toast from Rust (English in the mock).waitFor()
    await wait(500)
  }],
  // the live view beside the conversation (below 960 px a chip in the top bar that opens it as a sheet)
  ['chat-live', 'chat-live', async (p) => {
    await p.getByRole('radio', { name: /Shop/ }).or(p.locator('.lview-chip')).first().waitFor()
    await p.locator('.lview img, .lview-chip img').first().waitFor()
    await wait(700)
  }],
  ['chat-live-sheet', 'chat-live', async (p) => {
    const chip = p.locator('.lview-chip')
    await p.getByRole('radio', { name: /Shop/ }).or(chip).first().waitFor()
    if (await chip.count()) await chip.click()
    await p.getByRole('radio', { name: /Work/ }).click()
    await p.locator('.lview img').first().waitFor()
    await wait(700)
  }],
  ['chat-live-paused', 'chat-live-paused', async (p) => {
    const chip = p.locator('.lview-chip')
    await p.locator('.lview, .lview-chip').first().waitFor()
    if (await chip.count()) await chip.click()
    await p.getByText(K('live.stale')).waitFor({ timeout: 15000 })
    await wait(300)
  }],
  ['chat-error', 'chat-error', async (p) => { await p.getByRole('alert').first().waitFor(); await wait(300) }],
  ['chat-agent-picker', 'chat-empty', async (p) => {
    await p.getByRole('button', { name: /Claude Code/ }).first().click()
    await p.getByRole('menu').waitFor()
  }],
  ['tasks', 'tasks', async (p) => { await p.getByText('Check LinkedIn messages').waitFor(); await wait(300) }],
  ['tasks-empty', 'tasks-empty', async (p) => { await p.getByText(L('No tasks yet')).waitFor(); await wait(200) }],
  ['task-detail', 'task-detail', async (p) => { await p.getByRole('heading', { name: 'Order status' }).waitFor(); await wait(300) }],
  ['identities', 'identities'],
  ['identities-menu', 'identities', async (p) => {
    await p.getByRole('button', { name: K('profiles.more.label', { name: 'Work' }) }).click()
    await p.getByRole('menu').waitFor()
  }],
  ['identities-new', 'identities', async (p) => {
    await p.getByRole('button', { name: L('New profile') }).click()
    await p.keyboard.type('Travel')
  }],
  ['identities-new-more', 'identities', async (p) => {
    await p.getByRole('button', { name: L('New profile') }).click()
    await p.keyboard.type('Travel')
    await p.getByRole('radio', { name: 'SOCKS5' }).click()
    await p.getByRole('button', { name: L('More options'), exact: true }).click()
    await wait(200)
  }],
  ['identities-delete', 'identities', async (p) => {
    await p.getByRole('button', { name: K('profiles.more.label', { name: 'Personal' }) }).click()
    await p.getByRole('menuitem', { name: L('Delete profile') }).click()
    await p.getByRole('dialog').waitFor()
    await wait(300)
  }],
  ['identities-empty', 'identities-empty'],
  ['identities-error', 'identities-error'],
  ['agents', 'agents'],
  ['agents-connect', 'agents', async (p) => {
    await p.getByRole('button', { name: K('agents.connect', { name: 'Claude Code' }) }).click()
    await p.getByRole('dialog').getByText(L('Run this command')).waitFor()
    await wait(300)
  }],
  ['agents-connect-reveal', 'agents', async (p) => {
    await p.getByRole('button', { name: K('agents.connect', { name: 'Hermes' }) }).click()
    await p.getByRole('dialog').getByText(K('agents.connectDialog.edit', { path: '~/.hermes/config.yaml' })).waitFor()
    await p.getByRole('dialog').getByRole('button', { name: L('Show token') }).click()
    await wait(300)
  }],
  ['settings', 'settings'],
  ['settings-engine-missing', 'settings-engine-missing', async (p) => { await p.getByText(L('Engine not found'), { exact: true }).scrollIntoViewIfNeeded(); await wait(200) }],
  ['browsers-engine-down', 'engine-down', async (p) => { await p.getByText(L("Burrowser couldn't start its browser engine")).waitFor(); await wait(200) }],
  ['browsers', 'browsers', async (p) => { await p.locator('.bcard img').first().waitFor(); await wait(400) }],
  ['browsers-tucked', 'browsers', async (p) => {
    await p.getByRole('button', { name: L('Tuck away') }).click()
    await wait(600)
  }],
  ['browsers-close-confirm', 'browsers', async (p) => {
    await p.getByRole('button', { name: K('browsers.close.label', { name: 'Work' }) }).click()
    await p.getByRole('dialog').waitFor()
    await wait(300)
  }],
  ['browsers-empty', 'browsers-empty'],
  ['browsers-none', 'browsers-none'],
  ['browsers-error', 'browsers-error', async (p) => { await p.getByRole('alert').waitFor() }],
  ['identity', 'identity', async (p) => { await p.getByText('github.com').waitFor() }],
  ['identity-fingerprint', 'identity', async (p) => { await p.getByRole('heading', { name: L('Fingerprint') }).scrollIntoViewIfNeeded(); await wait(200) }],
  ['identity-idle', 'identity-idle', async (p) => { await p.getByText(L('Open the browser to see sites')).waitFor() }],
  ['identity-fingerprint-proxy', 'identity-idle', async (p) => { await p.getByText(L('Time zone and language')).scrollIntoViewIfNeeded(); await wait(200) }],
  ['identity-fingerprint-new', 'identity-idle', async (p) => {
    await p.getByRole('button', { name: L('New fingerprint') }).click()
    await p.getByRole('dialog').waitFor()
    await wait(300)
  }],
  ['identity-proxy', 'identity-idle', async (p) => { await p.getByRole('heading', { name: L('Proxy') }).scrollIntoViewIfNeeded(); await wait(200) }],
  ['identity-proxy-error', 'identity-idle', async (p) => {
    await p.locator('.proxy__host input').fill('http://a b')
    await p.getByRole('button', { name: L('Save proxy') }).click()
    await p.getByText(K('proxy.error.hostOnly')).waitFor()
    await p.getByRole('heading', { name: L('Proxy') }).scrollIntoViewIfNeeded()
  }],
  ['identity-proxy-test', 'identity-idle', async (p) => {
    await p.getByRole('button', { name: L('Test proxy') }).click()
    await p.getByText(R('proxy.test.line')).waitFor()
    await p.getByRole('heading', { name: L('Proxy') }).scrollIntoViewIfNeeded()
  }],
  ['identity-proxy-test-failed', 'identity-idle', async (p) => {
    await p.locator('#proxy-password').fill('wrong')
    await p.getByRole('button', { name: L('Test proxy') }).click()
    await p.getByText("didn't accept").waitFor()
    await p.getByRole('heading', { name: L('Proxy') }).scrollIntoViewIfNeeded()
  }],
  ['identity-sync', 'identity-idle', async (p) => {
    await p.getByRole('switch').click()
    await p.getByRole('button', { name: K('profile.sync.now') }).waitFor()
    await p.getByRole('heading', { name: K('profile.export.title') }).scrollIntoViewIfNeeded()
  }],
  ['identity-sync-conflict', 'sync-conflict', async (p) => {
    await p.getByRole('button', { name: L('Profiles') }).first().click()
    await p.locator('.list__row', { hasText: K('profiles.meta.conflict') }).locator('.list__name').click()
    await p.getByRole('button', { name: K('profile.sync.conflict.here') }).scrollIntoViewIfNeeded({ timeout: 5000 })
  }],
  ['identity-export', 'identity-idle', async (p) => {
    await p.getByRole('button', { name: K('profile.export.action') }).click()
    await p.getByRole('dialog').waitFor()
  }],
  ['identity-storage', 'identity-idle', async (p) => { await p.getByRole('heading', { name: L('Danger zone') }).scrollIntoViewIfNeeded(); await wait(200) }],
  ['identity-clear', 'identity-idle', async (p) => {
    await p.getByRole('button', { name: L('Clear browsing data') }).click()
    await p.getByRole('dialog').waitFor()
    await wait(300)
  }],
  ['identity-error', 'identity-error', async (p) => { await p.getByRole('alert').waitFor() }],
]

const browser = await chromium.launch({ channel: process.env.BW_CHANNEL || undefined, executablePath: process.env.BW_CHROMIUM || undefined })
const sizes = [
  ['1280', { width: 1280, height: 800 }],
  ['900', { width: 900, height: 700 }],
].filter(([sz]) => !sizeFilter || sizeFilter.includes(sz))
let n = 0
const failed = []
// BW_AUDIT=1: list text that is cut off or spills out of its box, per shot, in <out>/audit.json
const audit = process.env.BW_AUDIT ? {} : null
function findClipped() {
  const found = []
  const label = (el) => `${el.tagName.toLowerCase()}.${[...el.classList].join('.')}`
  for (const el of document.querySelectorAll('body *')) {
    const r = el.getBoundingClientRect()
    if (!r.width || !r.height || r.bottom < 0 || r.top > innerHeight) continue
    const text = [...el.childNodes].filter((c) => c.nodeType === 3).map((c) => c.textContent).join('').trim()
    if (!text) continue
    const cs = getComputedStyle(el)
    if (el.scrollWidth > el.clientWidth + 1 && cs.overflowX !== 'visible' && cs.overflowX !== 'auto' && cs.overflowX !== 'scroll') {
      found.push({ kind: 'clipped', el: label(el), text: el.textContent.trim().slice(0, 80), title: el.title || el.closest('[title]')?.title || null })
    }
    const parent = el.parentElement
    if (parent && cs.display !== 'inline') {
      const pr = parent.getBoundingClientRect()
      if (r.right > pr.right + 2 || r.left < pr.left - 2) found.push({ kind: 'spills', el: label(el), text: text.slice(0, 80) })
    }
  }
  return found
}
for (const theme of themes) {
  for (const [sz, viewport] of sizes) {
    const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: theme, reducedMotion: 'reduce' })
    for (const [name, scenario, steps] of SHOTS) {
      if (filter && !name.includes(filter)) continue
      const p = await ctx.newPage()
      p.on('pageerror', (e) => console.error(`[${name}] pageerror`, e.message))
      p.on('console', (m) => m.type() === 'error' && console.error(`[${name}] console`, m.text()))
      try {
        await p.goto(`${base}/?scenario=${scenario}&theme=${theme}${lang ? `&lang=${lang}` : ''}`)
        await p.evaluate(() => document.fonts.ready)
        await wait(scenario === 'loading' ? 300 : 1000)
        if (steps) await steps(p)
        await p.screenshot({ path: join(out, `${name}-${theme}-${sz}.png`) })
        if (audit) audit[`${name}-${theme}-${sz}`] = await p.evaluate(findClipped)
        n++
      } catch (e) {
        failed.push(`${name}-${theme}-${sz}`)
        console.error(`[${name}] failed`, e.message.split('\n')[0])
      }
      await p.close()
    }
    await ctx.close()
  }
  // the toast window is its own 408x236 page
  if (!filter || 'toast'.includes(filter)) {
    const ctx = await browser.newContext({ viewport: { width: 408, height: 236 }, deviceScaleFactor: 2, colorScheme: theme })
    const p = await ctx.newPage()
    await p.goto(`${base}/toast.html?scenario=toast&theme=${theme}${lang ? `&lang=${lang}` : ''}`)
    await p.evaluate(() => document.fonts.ready)
    await wait(1200)
    await p.screenshot({ path: join(out, `toast-${theme}.png`), omitBackground: true })
    await ctx.close()
    n++
  }
}
await browser.close()
if (audit) writeFileSync(join(out, 'audit.json'), JSON.stringify(audit, null, 1))
console.log(`saved ${n} screenshots to ${out}`)
if (failed.length) {
  console.error(`failed: ${failed.join(', ')}`)
  process.exitCode = 1
}

// Makes the pictures in README.md from the real UI running on sample data.
// Usage: pnpm ui:dev in one terminal, then: BW_CHROMIUM=<headless Chromium> node ui/scripts/readme-media.mjs
// Needs ffmpeg on PATH. Writes design/readme/demo.gif and design/readme/profiles.png.
import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..')
const base = process.env.BW_UI_URL ?? 'http://127.0.0.1:1420'
const out = join(root, 'design', 'readme')
const frames = mkdtempSync(join(tmpdir(), 'bw-readme-'))
mkdirSync(out, { recursive: true })

const browser = await chromium.launch({ executablePath: process.env.BW_CHROMIUM })
const signInPage = async () => {
  const page = await browser.newPage({ viewport: { width: 640, height: 400 } })
  await page.setContent(`<body style="margin:0;height:400px;display:grid;place-items:center;background:#eef1fb;font:14px sans-serif">
    <div style="background:#fff;border-radius:12px;padding:26px;width:230px;box-shadow:0 8px 30px #0002">
    <b style="color:#3355ff;font-size:17px">Larkmail</b><h3 style="margin:14px 0">Sign in</h3>
    <div style="border:1px solid #ccd;border-radius:6px;padding:9px;color:#889;margin-bottom:9px">Email</div>
    <div style="border:1px solid #ccd;border-radius:6px;padding:9px;color:#889;margin-bottom:14px">Password</div>
    <div style="background:#3355ff;color:#fff;border-radius:6px;padding:10px;text-align:center">Continue</div></div></body>`)
  const picture = await page.screenshot({ type: 'jpeg', quality: 90 })
  await page.close()
  return picture
}
const open = async (scenario, size, scale, signIn) => {
  const context = await browser.newContext({ viewport: size, deviceScaleFactor: scale, colorScheme: 'light', locale: 'en-US' })
  const page = await context.newPage()
  // The recorded session names a real site; the pictures show a made-up one, at a pace people can follow.
  await page.route(/\/src\/bridge\/mock\.ts|claude-inbox\.jsonl/, async (route) => {
    const r = await route.fetch()
    const body = (await r.text())
      .replaceAll('www.linkedin.com', 'mail.larkmail.example')
      .replaceAll('linkedin.com', 'larkmail.example')
      .replaceAll('LinkedIn', 'Larkmail')
      .replaceAll(/name: "Free",\s*maxConcurrentBrowsers: 1/g, 'name: "Basic", maxConcurrentBrowsers: 5')
      .replaceAll('fast ? 70 : 650', '650')
      .replaceAll('queued = 1', 'queued = 0')
      .replaceAll('"unavailable" : "preview"', '"unavailable" : "engine"')
    await route.fulfill({ response: r, body })
  })
  if (signIn) await page.route(/preview\/login\.jpg(?!.*import)/, (route) => route.fulfill({ contentType: 'image/jpeg', body: signIn }))
  await page.goto(`${base}/?scenario=${scenario}`)
  return page
}

try {
  const still = await open('browsers', { width: 1280, height: 800 }, 2)
  await still.getByText('Running now').waitFor()
  await still.waitForTimeout(1500)
  await still.screenshot({ path: join(out, 'profiles.png') })
  await still.context().close()

  const page = await open('chat', { width: 1200, height: 780 }, 1, await signInPage())
  // the clip starts once the sample profiles are there, not on the empty screen before them
  await page.getByText('No profile', { exact: true }).waitFor({ state: 'detached' })
  let shooting = true
  let n = 0
  const times = []
  const shoot = (async () => {
    while (shooting) {
      const at = Date.now()
      const png = await page.screenshot()
      writeFileSync(join(frames, `${String(n++).padStart(5, '0')}.png`), png)
      times.push(at)
      await new Promise((r) => setTimeout(r, Math.max(0, 100 - (Date.now() - at))))
    }
  })().catch((e) => {
    // the browser closes under the loop when a step below fails; that step's error is the one to show
    if (shooting) console.error(`stopped taking frames: ${e.message.split('\n')[0]}`)
  })

  // this scenario sends the prompt by itself
  const banner = page.locator('.handoff-banner').first()
  await banner.waitFor({ timeout: 20000 })
  await page.waitForTimeout(2200)
  await page.locator('.handoff-banner__actions button').first().click()
  await page.waitForTimeout(1800)
  await page.getByRole('button', { name: 'Hand back to agent' }).first().click()
  await page.getByText(/^Finished in/).waitFor({ timeout: 20000 })
  await page.waitForTimeout(2500)
  shooting = false
  await shoot

  // each frame keeps the time it was really on screen
  const list = times.map((t, i) => `file '${String(i).padStart(5, '0')}.png'\nduration ${((times[i + 1] ?? t + 100) - t) / 1000}`)
  writeFileSync(join(frames, 'list.txt'), list.join('\n') + '\n')
  const look = 'fps=8,scale=1000:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=128:stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle'
  execFileSync('ffmpeg', ['-y', '-loglevel', 'error', '-f', 'concat', '-i', join(frames, 'list.txt'), '-vf', look, '-loop', '0', join(out, 'demo.gif')])
} finally {
  await browser.close()
  rmSync(frames, { recursive: true, force: true })
}

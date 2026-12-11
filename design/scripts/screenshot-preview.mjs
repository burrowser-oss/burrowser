#!/usr/bin/env node
// Screenshot design/preview.html in light and dark into design/preview-{light,dark}.png.
// Headless Chromium via playwright-core (no window). Override the browser with $BW_CHROMIUM.
// Usage (from the repo root): node design/scripts/screenshot-preview.mjs
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const design = path.dirname(here);
const require = createRequire(path.join(path.dirname(design), 'package.json'));
const { chromium } = require('playwright-core');

const browser = await chromium.launch({
  headless: true,
  ...(process.env.BW_CHROMIUM ? { executablePath: process.env.BW_CHROMIUM } : {}),
});
try {
  for (const theme of ['light', 'dark']) {
    const page = await browser.newPage({ viewport: { width: 1360, height: 900 }, deviceScaleFactor: 1, colorScheme: theme });
    await page.goto(pathToFileURL(path.join(design, 'preview.html')).href + '#' + theme);
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(900); // let entrance animations settle
    const out = path.join(design, `preview-${theme}.png`);
    await page.screenshot({ path: out, fullPage: true });
    console.log('wrote', path.relative(process.cwd(), out));
    await page.close();
  }
} finally {
  await browser.close();
}

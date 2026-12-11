#!/usr/bin/env node
// Export Burrowser logo PNGs (favicon, apple-touch, app icon, tray) from the SVG sources.
//
// Renders with playwright-core in a headless Chromium (no window, no focus change).
// Browser: $BW_CHROMIUM if set, otherwise the Playwright-managed headless shell
// (install once with `pnpm exec playwright-core install chromium-headless-shell`).
//
// Usage (from the repo root): node design/scripts/export-icons.mjs
import { createRequire } from 'node:module';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const design = path.dirname(here);
const repo = path.dirname(design);
const logo = path.join(design, 'logo');
const out = path.join(logo, 'png');

const require = createRequire(path.join(repo, 'package.json'));
const { chromium } = require('playwright-core');

// [source svg, output file, size, options]
const jobs = [
  ['favicon-16.svg', 'favicon-16.png', 16],
  ['favicon.svg', 'favicon-32.png', 32],
  ['favicon.svg', 'favicon-48.png', 48],
  ['favicon.svg', 'icon-192.png', 192],
  // iOS masks the corners itself, so the touch icon is full-bleed.
  ['favicon.svg', 'apple-touch-icon.png', 180, { square: true }],
  ['app-icon.svg', 'app-icon-512.png', 512],
  ['app-icon.svg', 'app-icon-1024.png', 1024],
  ['mark.svg', 'mark-512.png', 512],
  // macOS template images: black on transparent, 16pt canvas, @2x for Retina.
  ['tray-template.svg', 'trayTemplate.png', 16, { tray: true }],
  ['tray-template.svg', 'trayTemplate@2x.png', 32, { tray: true }],
  ['tray-template-attention.svg', 'trayAttentionTemplate.png', 16, { tray: true }],
  ['tray-template-attention.svg', 'trayAttentionTemplate@2x.png', 32, { tray: true }],
];

function pageHtml(svg, size, opts = {}) {
  let src = svg;
  if (opts.square) src = src.replace(/rx="14"/, 'rx="0"');
  const uri = 'data:image/svg+xml;base64,' + Buffer.from(src).toString('base64');
  // Tray glyphs are 4:3; center them in the square canvas with a little air.
  const img = opts.tray
    ? `<img src="${uri}" style="position:absolute;left:0;top:${size * 0.125}px;width:${size}px;height:${size * 0.75}px">`
    : `<img src="${uri}" style="position:absolute;inset:0;width:${size}px;height:${size}px">`;
  return `<!doctype html><html><body style="margin:0;background:transparent">
<div id="c" style="position:relative;width:${size}px;height:${size}px">${img}</div></body></html>`;
}

// ICO with embedded PNG images (supported by every current browser and Windows Vista+).
function buildIco(pngs) {
  const header = Buffer.alloc(6);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(pngs.length, 4);
  const dir = Buffer.alloc(16 * pngs.length);
  let offset = 6 + dir.length;
  pngs.forEach(({ size, data }, i) => {
    const o = i * 16;
    dir.writeUInt8(size >= 256 ? 0 : size, o);
    dir.writeUInt8(size >= 256 ? 0 : size, o + 1);
    dir.writeUInt8(0, o + 2);
    dir.writeUInt8(0, o + 3);
    dir.writeUInt16LE(1, o + 4);
    dir.writeUInt16LE(32, o + 6);
    dir.writeUInt32LE(data.length, o + 8);
    dir.writeUInt32LE(offset, o + 12);
    offset += data.length;
  });
  return Buffer.concat([header, dir, ...pngs.map((p) => p.data)]);
}

const browser = await chromium.launch({
  headless: true,
  ...(process.env.BW_CHROMIUM ? { executablePath: process.env.BW_CHROMIUM } : {}),
});
try {
  await mkdir(out, { recursive: true });
  const page = await browser.newPage({ deviceScaleFactor: 1 });
  const icoParts = [];
  for (const [file, name, size, opts] of jobs) {
    const svg = await readFile(path.join(logo, file), 'utf8');
    await page.setViewportSize({ width: Math.max(size, 64), height: Math.max(size, 64) });
    await page.setContent(pageHtml(svg, size, opts));
    await page.waitForFunction(() => [...document.images].every((i) => i.complete));
    const data = await page.locator('#c').screenshot({ omitBackground: true });
    await writeFile(path.join(out, name), data);
    if (file.startsWith('favicon') && /^favicon-\d+\.png$/.test(name)) icoParts.push({ size, data });
    console.log('wrote', path.relative(repo, path.join(out, name)));
  }
  await writeFile(path.join(out, 'favicon.ico'), buildIco(icoParts));
  console.log('wrote', path.relative(repo, path.join(out, 'favicon.ico')));
} finally {
  await browser.close();
}

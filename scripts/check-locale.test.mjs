// Tests for scripts/check-locale.mjs. Run: node --test scripts/
import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { checkLocaleFile, formatProblems, main } from './check-locale.mjs'

const EN = { 'a.title': 'Open Burrowser', 'n.one': '{n} task', 'n.other': '{n} tasks', 'test.x': 'fixture' }

function withLocales(files, fn) {
  const dir = mkdtempSync(join(tmpdir(), 'locales-'))
  try {
    for (const [name, body] of Object.entries(files)) writeFileSync(join(dir, name), typeof body === 'string' ? body : JSON.stringify(body))
    return fn(dir)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

test('a complete file has no problems', () => {
  withLocales({ 'en.json': EN, 'banned.json': { de: ['stealth'] }, 'de.json': { 'a.title': 'Burrowser öffnen', 'n.one': '{n} Aufgabe', 'n.other': '{n} Aufgaben' } }, (dir) => {
    assert.deepEqual(checkLocaleFile('de', { dir }), [])
  })
})

test('reports problems grouped and readable', () => {
  withLocales({ 'en.json': EN, 'banned.json': { ko: ['stealth', '우회'] }, 'ko.json': { 'a.title': '열기 우회', 'n.one': '{n}', 'x': 'y' } }, (dir) => {
    const problems = checkLocaleFile('ko', { dir })
    assert.deepEqual(problems.map((p) => p.kind).sort(), ['banned', 'brand', 'extra', 'plural-extra', 'plural-missing'].sort())
    const text = formatProblems('ko', problems)
    assert.match(text, /^ko: 5 problems/)
    assert.match(text, /Missing plural forms \(1\):\n {2}n\.other: missing plural form "other" \(ko uses: other\)/)
    assert.match(text, /Banned words \(1\):\n {2}a\.title: contains banned word "우회"/)
  })
})

test('reports invalid JSON', () => {
  withLocales({ 'en.json': EN, 'banned.json': {}, 'fr.json': '{ "a": ' }, (dir) => {
    const problems = checkLocaleFile('fr', { dir })
    assert.equal(problems.length, 1)
    assert.equal(problems[0].kind, 'invalid-json')
  })
})

test('main exits 2 on a bad language and 0 on a clean file', () => {
  const out = { lines: [], log(s) { this.lines.push(s) }, error(s) { this.lines.push(s) } }
  assert.equal(main(['xx'], out), 2)
  assert.match(out.lines.join('\n'), /Usage/)
  assert.equal(main([], out), 2)
  assert.equal(main(['en'], out), 0)
})

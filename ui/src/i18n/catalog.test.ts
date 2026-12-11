// Catalog checks: complete languages match en.json key for key; every catalog parses and has no unknown keys.
// The rules live in scripts/check-locale.mjs, which translators run on their own file.
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { checkCatalog, LOCALES_DIR } from '../../../scripts/check-locale.mjs'
import { LANGS, type Lang } from './core'

/** Languages whose catalog must be complete. */
const COMPLETE: Lang[] = ['en', 'zh-CN', 'zh-TW', 'ja', 'ko', 'es', 'pt-BR', 'de', 'fr']

const read = (name: string) => readFileSync(join(LOCALES_DIR, name), 'utf8')
const en = JSON.parse(read('en.json')) as Record<string, string>
const banned = JSON.parse(read('banned.json')) as Record<string, string[]>
const messages = (lang: Lang, complete: boolean) =>
  checkCatalog({ lang, text: read(`${lang}.json`), en, banned: banned[lang] ?? [], complete }).map((p) => p.message)

describe('banned.json', () => {
  it('has a word list for every language', () => {
    for (const lang of LANGS) expect(banned[lang]?.length, lang).toBeGreaterThan(0)
  })
  it('bans stealth everywhere', () => {
    for (const lang of LANGS) expect(banned[lang].map((w) => w.toLowerCase()), lang).toContain('stealth')
  })
})

describe.each(LANGS)('%s.json', (lang) => {
  it('parses and has no keys en.json lacks', () => expect(messages(lang, false)).toEqual([]))
})

it('marks every language as complete', () => {
  expect(COMPLETE).toHaveLength(9)
  expect([...COMPLETE]).toEqual([...LANGS])
})

describe.each(COMPLETE)('%s.json is complete', (lang) => {
  it('matches en.json: keys, placeholders, Burrowser, banned words', () => expect(messages(lang, true)).toEqual([]))
})

describe('checkCatalog', () => {
  const base = { 'a.title': 'Open Burrowser', 'a.hint': 'Hello {name}', 'n.one': '{n} task', 'n.other': '{n} tasks', 'every.one': 'Every hour', 'every.other': 'Every {n} hours', 'time.short_format': '%-I:%M %p', 'test.x': 'fixture' }
  const check = (lang: Lang, cat: object, complete = true, words: string[] = []) =>
    checkCatalog({ lang, text: JSON.stringify(cat), en: base, banned: words, complete }).map((p) => p.kind)

  it('accepts a good catalog', () => {
    expect(check('de', { 'a.title': 'Burrowser öffnen', 'a.hint': 'Hallo {name}', 'n.one': '{n} Aufgabe', 'n.other': '{n} Aufgaben', 'every.one': 'Jede Stunde', 'every.other': 'Alle {n} Stunden', 'time.short_format': '%H:%M' })).toEqual([])
  })
  it('takes only .other for languages without a singular', () => {
    const ja = { 'a.title': 'Burrowser を開く', 'a.hint': 'こんにちは {name}', 'n.other': '{n} 件', 'every.other': '{n} 時間ごと', 'time.short_format': '%H:%M' }
    expect(check('ja', ja)).toEqual([])
    expect(check('ja', { ...ja, 'n.one': '1 件' })).toEqual(['plural-extra'])
  })
  it('requires every plural form the language uses', () => {
    const fr = { 'a.title': 'Ouvrir Burrowser', 'a.hint': 'Bonjour {name}', 'n.one': '{n} tâche', 'n.other': '{n} tâches', 'every.one': 'Toutes les heures', 'every.other': 'Toutes les {n} heures', 'time.short_format': '%H:%M' }
    expect(check('fr', fr)).toEqual(['plural-missing', 'plural-missing'])
    expect(check('fr', { ...fr, 'n.many': '{n} de tâches', 'every.many': 'Toutes les {n} heures' })).toEqual([])
  })
  it('finds missing and unknown keys, placeholders, brand, banned words, time format', () => {
    const kinds = check('de', { 'a.title': 'Öffnen', 'a.hint': 'Hallo {nom}', 'n.one': '{n} Aufgabe', 'n.other': 'Aufgaben stealth', 'every.other': 'Alle {n} Stunden', 'x.y': 'z', 'time.short_format': '%I:%M' }, true, ['stealth'])
    expect(kinds.sort()).toEqual(['banned', 'brand', 'extra', 'plural-missing', 'time-format', 'vars', 'vars'].sort())
  })
  it('accepts reordered placeholders', () => {
    expect(check('ja', { 'a.title': 'Burrowser', 'a.hint': '{name}', 'n.other': '{n}', 'every.other': '{n}', 'time.short_format': '%H:%M' }, false)).toEqual([])
    const two = { k: '{agent} wants to use {tool}' }
    expect(checkCatalog({ lang: 'de', text: JSON.stringify({ k: '{tool} möchte {agent} nutzen' }), en: two }).map((p) => p.kind)).toEqual([])
  })
  it('matches banned words regardless of case', () => {
    expect(check('de', { 'a.title': 'Burrowser STEALTH', 'a.hint': 'Hallo {name} CAMOUFLAGE', 'n.one': '{n}', 'n.other': '{n}', 'every.one': 'x', 'every.other': '{n}', 'time.short_format': '%H:%M' }, true, ['Stealth', 'camouflage'])).toEqual(['banned', 'banned'])
  })
  it('reports duplicate keys, also for incomplete languages', () => {
    const text = '{ "a.title": "Burrowser 1", "a.hint": "{name} \\"a.title\\": x", "a.title": "Burrowser 2" }'
    expect(checkCatalog({ lang: 'es', text, en: base, complete: false }).map((p) => p.kind)).toEqual(['duplicate'])
    expect(checkCatalog({ lang: 'es', text: '{ "a": { "b": 1, "b": 2 } }', en: base, complete: false }).filter((p) => p.kind === 'duplicate')).toEqual([])
  })
  it('checks only parsing and unknown keys for incomplete languages', () => {
    expect(check('es', { 'a.title': 'nada' }, false)).toEqual([])
    expect(check('es', { 'nope': 'x' }, false)).toEqual(['extra'])
    expect(checkCatalog({ lang: 'es', text: '{ bad', en: base, complete: false }).map((p) => p.kind)).toEqual(['invalid-json'])
  })
})

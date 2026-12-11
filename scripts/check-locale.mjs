#!/usr/bin/env node
// Checks one translation catalog in locales/ against locales/en.json.
// Run: node scripts/check-locale.mjs <lang>   (exits 1 when it finds problems)
// The pure checkCatalog() is also used by ui/src/i18n/catalog.test.ts.
import { readFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

export const LANGS = ['en', 'zh-CN', 'zh-TW', 'ja', 'ko', 'es', 'pt-BR', 'de', 'fr']
export const LOCALES_DIR = resolve(dirname(fileURLToPath(import.meta.url)), '..', 'locales')

const PLURAL_SUFFIX = /^(.*)\.(zero|one|two|few|many|other)$/
const VAR = /\{(\w+)\}/g
const BRAND = 'Burrowser'
const TIME_FORMAT_KEY = 'time.short_format'
const TIME_FORMAT_24H = '%H:%M'

const isTestKey = (key) => key.startsWith('test.')

function vars(text) {
  return [...new Set([...text.matchAll(VAR)].map((m) => m[1]))].sort()
}

const sameSet = (a, b) => a.length === b.length && a.every((v, i) => v === b[i])
const show = (list) => (list.length ? list.map((v) => `{${v}}`).join(' ') : 'none')

/** Plural categories the language uses, as Intl.PluralRules (CLDR) reports them. */
export function pluralCategories(lang) {
  return new Intl.PluralRules(lang).resolvedOptions().pluralCategories
}

/** Base keys that are plurals in English: both base.one and base.other exist. */
export function pluralBases(en) {
  const bases = new Set()
  for (const key of Object.keys(en)) {
    const m = PLURAL_SUFFIX.exec(key)
    if (m && `${m[1]}.one` in en && `${m[1]}.other` in en) bases.add(m[1])
  }
  return bases
}

/**
 * Every key a complete catalog for lang has, mapped to the English variants its {vars} may match.
 * Plural keys follow the language's own categories; test.* keys are fixtures and left out.
 */
export function expectedKeys(lang, en) {
  const bases = pluralBases(en)
  const cats = pluralCategories(lang)
  const out = new Map()
  for (const key of Object.keys(en)) {
    if (isTestKey(key)) continue
    const m = PLURAL_SUFFIX.exec(key)
    if (m && bases.has(m[1])) continue
    out.set(key, [en[key]])
  }
  for (const base of bases) {
    if (isTestKey(base)) continue
    const one = en[`${base}.one`]
    const other = en[`${base}.other`]
    // a language's "one" may read like the English one ("Every hour") or the English other ("{n} ...")
    for (const cat of cats) out.set(`${base}.${cat}`, cat === 'one' ? [one, other] : [other])
  }
  return out
}

/**
 * Keys that appear more than once in the top-level object of valid JSON text.
 * JSON.parse keeps the last one silently, so this scans the text itself.
 */
export function duplicateKeys(text) {
  const seen = new Set()
  const dups = new Set()
  let depth = 0
  for (let i = 0; i < text.length; i++) {
    const c = text[i]
    if (c === '{' || c === '[') depth++
    else if (c === '}' || c === ']') depth--
    else if (c === '"') {
      let j = i + 1
      while (text[j] !== '"') j += text[j] === '\\' ? 2 : 1
      const str = JSON.parse(text.slice(i, j + 1))
      i = j
      let k = j + 1
      while (/\s/.test(text[k] ?? '')) k++
      if (depth === 1 && text[k] === ':') {
        if (seen.has(str)) dups.add(str)
        seen.add(str)
      }
    }
  }
  return [...dups]
}

/**
 * Checks the raw JSON text of lang's catalog. Returns a list of problems, empty when all is well.
 * complete: false checks only that the file parses and has no keys English lacks.
 * Each problem is { kind, key, message }.
 */
export function checkCatalog({ lang, text, en, banned = [], complete = true }) {
  const problems = []
  const add = (kind, key, message) => problems.push({ kind, key, message })

  let cat
  try {
    cat = JSON.parse(text)
  } catch (e) {
    add('invalid-json', '', `${lang}.json is not valid JSON: ${e.message}`)
    return problems
  }
  if (cat === null || typeof cat !== 'object' || Array.isArray(cat)) {
    add('invalid-json', '', `${lang}.json must be one JSON object of "key": "text" pairs`)
    return problems
  }
  for (const key of duplicateKeys(text)) add('duplicate', key, `${key}: appears more than once; only the last one counts`)

  const expected = expectedKeys(lang, en)
  const bases = pluralBases(en)
  const cats = pluralCategories(lang)

  for (const key of Object.keys(cat)) {
    if (isTestKey(key) || expected.has(key)) continue
    const m = PLURAL_SUFFIX.exec(key)
    if (m && bases.has(m[1])) {
      add('plural-extra', key, `${key}: ${lang} has no "${m[2]}" plural form. It uses: ${cats.join(', ')}`)
    } else {
      add('extra', key, `${key}: not in en.json. Remove it or check the spelling`)
    }
  }
  if (!complete) return problems

  for (const [key, refs] of expected) {
    if (!(key in cat)) {
      const m = PLURAL_SUFFIX.exec(key)
      const plural = m && bases.has(m[1])
      add(plural ? 'plural-missing' : 'missing', key, plural ? `${key}: missing plural form "${m[2]}" (${lang} uses: ${cats.join(', ')})` : `${key}: missing`)
      continue
    }
    const value = cat[key]
    if (typeof value !== 'string') {
      add('not-string', key, `${key}: must be a string`)
      continue
    }
    const enText = refs[refs.length - 1]
    if (value.trim() === '' && enText.trim() !== '') add('empty', key, `${key}: empty`)
    if (value !== value.trim() && enText === enText.trim()) add('whitespace', key, `${key}: starts or ends with a space`)

    const got = vars(value)
    if (!refs.some((r) => sameSet(got, vars(r)))) {
      add('vars', key, `${key}: placeholders ${show(got)}, English has ${refs.map((r) => show(vars(r))).join(' or ')}`)
    }
    if (refs.every((r) => r.includes(BRAND)) && !value.includes(BRAND)) {
      add('brand', key, `${key}: must contain "${BRAND}" written exactly like that`)
    }
    const lower = value.toLowerCase()
    for (const word of banned) {
      if (lower.includes(word.toLowerCase())) add('banned', key, `${key}: contains banned word "${word}"`)
    }
    if (lang !== 'en' && key === TIME_FORMAT_KEY && value !== TIME_FORMAT_24H) {
      add('time-format', key, `${key}: must be "${TIME_FORMAT_24H}" (24-hour clock), got "${value}"`)
    }
  }
  return problems
}

/** Reads locales/ and checks one language. */
export function checkLocaleFile(lang, { dir = LOCALES_DIR, complete = true } = {}) {
  const en = JSON.parse(readFileSync(join(dir, 'en.json'), 'utf8'))
  const bannedAll = JSON.parse(readFileSync(join(dir, 'banned.json'), 'utf8'))
  const text = readFileSync(join(dir, `${lang}.json`), 'utf8')
  return checkCatalog({ lang, text, en, banned: bannedAll[lang] ?? [], complete })
}

const KIND_TITLES = {
  'invalid-json': 'Invalid JSON',
  duplicate: 'Duplicate keys',
  missing: 'Missing keys',
  'plural-missing': 'Missing plural forms',
  extra: 'Keys not in en.json',
  'plural-extra': 'Plural forms this language does not use',
  'not-string': 'Values that are not strings',
  empty: 'Empty values',
  whitespace: 'Leading or trailing spaces',
  vars: 'Placeholder mismatches',
  brand: 'Missing "Burrowser"',
  banned: 'Banned words',
  'time-format': 'Time format',
}

/** A readable report, grouped by kind. */
export function formatProblems(lang, problems) {
  if (problems.length === 0) return `${lang}: no problems`
  const lines = [`${lang}: ${problems.length} problem${problems.length === 1 ? '' : 's'}`]
  for (const [kind, title] of Object.entries(KIND_TITLES)) {
    const list = problems.filter((p) => p.kind === kind)
    if (list.length === 0) continue
    lines.push('', `${title} (${list.length}):`)
    for (const p of list) lines.push(`  ${p.message}`)
  }
  return lines.join('\n')
}

export function main(argv = process.argv.slice(2), out = console) {
  const lang = argv[0]
  if (!lang || !LANGS.includes(lang)) {
    out.error(`Usage: node scripts/check-locale.mjs <lang>\nLanguages: ${LANGS.join(', ')}`)
    return 2
  }
  let problems
  try {
    problems = checkLocaleFile(lang)
  } catch (e) {
    out.error(`${lang}: ${e.message}`)
    return 1
  }
  out.log(formatProblems(lang, problems))
  return problems.length ? 1 : 0
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  process.exitCode = main()
}

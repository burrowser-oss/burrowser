import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { applyLang, en as enCatalog, followLanguage, I18nProvider, LANGUAGE_NAMES, LANGS, LOADABLE, loadCatalog, translate, translatePlural } from './index'
import type { I18nState } from '../bridge/types'
import { formatDate, formatNumber, relativeTime } from './format'
import { LanguagePicker } from '../screens/Settings'

// static render only: the provider gets its state injected, so the bridge is never called
vi.mock('../bridge', () => ({ api: {}, errorText: String, isMock: false }))

const en = { 'test.hello': 'Hello {name}', 'test.tasks.one': '{n} task', 'test.tasks.other': '{n} tasks' }

describe('translate', () => {
  it('substitutes once', () => expect(translate({}, en, 'test.hello', { name: '{name}' })).toBe('Hello {name}'))
  it('falls back to English, never the key', () => expect(translate({}, en, 'test.hello', { name: 'Ann' })).toBe('Hello Ann'))
  it('prefers the language catalog', () => expect(translate({ 'test.hello': 'Hallo {name}' }, en, 'test.hello', { name: 'Ann' })).toBe('Hallo Ann'))
  it('leaves unknown placeholders alone', () => expect(translate({}, { k: 'a {x} b' }, 'k')).toBe('a {x} b'))
})

describe('translatePlural', () => {
  it('picks plural forms', () => {
    expect(translatePlural('en', en, en, 'test.tasks', 1)).toBe('1 task')
    expect(translatePlural('en', en, en, 'test.tasks', 2)).toBe('2 tasks')
    expect(translatePlural('ja', {}, en, 'test.tasks', 1)).toBe('1 task')
  })
  it('uses the language forms and formats n', () => {
    const de = { 'test.tasks.one': '{n} Aufgabe', 'test.tasks.other': '{n} Aufgaben' }
    expect(translatePlural('de', de, en, 'test.tasks', 1200)).toBe('1.200 Aufgaben')
    expect(translatePlural('ja', { 'test.tasks.other': '{n} (ja)' }, en, 'test.tasks', 1)).toBe('1 (ja)')
  })
})

describe('format', () => {
  it('formats relative time per language', () => {
    expect(relativeTime(Date.now() - 3 * 60_000, 'de')).toMatch(/3 Minuten/)
  })
  it('keeps the English words', () => {
    const now = Date.now()
    expect(relativeTime(now - 20_000, 'en', { now })).toBe('just now')
    expect(relativeTime(null, 'en', { now })).toBe('Never used')
    expect(relativeTime(now - 2 * 3_600_000, 'en', { now })).toBe('2 hours ago')
  })
  it('takes the words from t', () => {
    const t = (k: string) => `<${k}>`
    expect(relativeTime(undefined, 'fr', { t })).toBe('<time.never>')
  })
  it('formats dates and numbers per language', () => {
    expect(formatNumber(1234567, 'de')).toBe('1.234.567')
    expect(formatNumber(1234567, 'en')).toBe('1,234,567')
    expect(formatDate(Date.UTC(2026, 11, 8, 12), 'de', { month: 'long', timeZone: 'UTC' })).toBe('Dezember')
  })
})

describe('loadCatalog', () => {
  it('bundles English and loads the others on demand', async () => {
    expect(await loadCatalog('en')).toBe(enCatalog)
    expect(LOADABLE).toEqual(LANGS.filter((l) => l !== 'en').sort())
    expect((await loadCatalog('de'))['test.hello']).toBe('Hallo {name}')
  })
})

describe('followLanguage', () => {
  function fakeBridge() {
    let answer!: (s: I18nState) => void
    let listener!: (s: I18nState) => void
    const bridge = {
      i18nGet: () => new Promise<I18nState>((r) => (answer = r)),
      on: ((_e: string, cb: (s: I18nState) => void) => {
        listener = cb
        return () => {}
      }) as never,
    }
    return { bridge, answer: (s: I18nState) => answer(s), event: (s: I18nState) => listener(s) }
  }

  it('applies the first answer', async () => {
    const f = fakeBridge()
    const seen: string[] = []
    followLanguage(f.bridge, (s) => seen.push(s.lang))
    f.answer({ setting: 'system', lang: 'ja' })
    await Promise.resolve()
    expect(seen).toEqual(['ja'])
  })

  it('lets an event during the first ask win over the older answer', async () => {
    const f = fakeBridge()
    const seen: string[] = []
    followLanguage(f.bridge, (s) => seen.push(s.lang))
    f.event({ setting: 'fr', lang: 'fr' })
    f.answer({ setting: 'system', lang: 'en' })
    await Promise.resolve()
    expect(seen).toEqual(['fr'])
  })
})

describe('applyLang', () => {
  it('sets lang on the document', () => {
    const doc = { documentElement: { lang: 'en' } }
    applyLang(doc, 'zh-CN')
    expect(doc.documentElement.lang).toBe('zh-CN')
  })
})

describe('LanguagePicker', () => {
  it('marks "System" when the setting follows the computer', () => {
    const html = renderToStaticMarkup(
      createElement(I18nProvider, { initial: { setting: 'system', lang: 'ja', catalog: {} }, children: createElement(LanguagePicker) }),
    )
    expect(html).toContain('<option value="system" selected="">System</option>')
  })

  it('shows the current choice and every language by its own name', () => {
    const html = renderToStaticMarkup(
      createElement(I18nProvider, { initial: { setting: 'de', lang: 'de', catalog: { 'settings.language.system': 'System (de)' } }, children: createElement(LanguagePicker) }),
    )
    expect(html).toMatch(/<option value="de" lang="de" selected="">Deutsch<\/option>/)
    expect(html.match(/selected=""/g)).toHaveLength(1)
    // the system option comes first, in the current language; the rest falls back to English
    expect(html).toContain('<select class="bw-input setting__select" aria-labelledby="language-label"><option value="system">System (de)</option>')
    expect(html).toContain('>Language</div>')
    for (const l of LANGS) expect(html).toContain(`>${LANGUAGE_NAMES[l]}</option>`)
    expect(LANGS).toHaveLength(9)
  })
})

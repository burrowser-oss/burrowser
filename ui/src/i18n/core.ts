// Pure translation helpers: no React and no bridge, so lib code and tests can import them freely.
import type { Lang } from '../bridge/types'
import enCatalog from '../../../locales/en.json'

export type { Lang }

/** A flat catalog: key -> text with {name} placeholders; plurals use .one / .other (.few, .many) suffixes. */
export type Catalog = Record<string, string>
export type Vars = Record<string, string | number>
export type T = (key: string, vars?: Vars) => string
export type TN = (key: string, n: number, vars?: Vars) => string

export const en: Catalog = enCatalog

export const LANGS: readonly Lang[] = ['en', 'zh-CN', 'zh-TW', 'ja', 'ko', 'es', 'pt-BR', 'de', 'fr']

/** Each language by its own name, as the language picker shows it. */
export const LANGUAGE_NAMES: Record<Lang, string> = {
  en: 'English',
  'zh-CN': '简体中文',
  'zh-TW': '繁體中文',
  ja: '日本語',
  ko: '한국어',
  es: 'Español',
  'pt-BR': 'Português (Brasil)',
  de: 'Deutsch',
  fr: 'Français',
}

export function isLang(s: unknown): s is Lang {
  return typeof s === 'string' && (LANGS as readonly string[]).includes(s)
}

/** One pass: text inside a substituted value is never replaced again. Unknown placeholders stay. */
export function interpolate(text: string, vars?: Vars): string {
  if (!vars) return text
  return text.replace(/\{(\w+)\}/g, (m, name: string) => (Object.prototype.hasOwnProperty.call(vars, name) ? String(vars[name]) : m))
}

/**
 * The text for key in cat, else in English. A key missing from English too is a bug;
 * it shows as the key so it is easy to find.
 */
export function translate(cat: Catalog, enCat: Catalog, key: string, vars?: Vars): string {
  const text = cat[key] ?? enCat[key]
  return interpolate(text ?? key, vars)
}

/** Plural form chosen by Intl.PluralRules; {n} is n formatted for the language. */
export function translatePlural(lang: Lang, cat: Catalog, enCat: Catalog, key: string, n: number, vars?: Vars): string {
  const all = { ...vars, n: new Intl.NumberFormat(lang).format(n) }
  const own = cat[`${key}.${new Intl.PluralRules(lang).select(n)}`] ?? cat[`${key}.other`]
  if (own !== undefined) return interpolate(own, all)
  // English forms follow English rules, whatever the language
  const fallback = enCat[`${key}.${new Intl.PluralRules('en').select(n)}`] ?? enCat[`${key}.other`]
  return interpolate(fallback ?? key, all)
}

/** English text, for code that runs outside the provider. */
export const tEn: T = (key, vars) => translate({}, en, key, vars)

/** English plural text, for code that runs outside the provider. */
export const tnEn: TN = (key, n, vars) => translatePlural('en', {}, en, key, n, vars)

let current: T = tEn

/** The provider's translator, for helpers that have none passed in (errorText). */
export function setCurrentT(t: T): void {
  current = t
}

/** Text in the language the app shows now; English outside the provider. */
export const tCurrent: T = (key, vars) => current(key, vars)

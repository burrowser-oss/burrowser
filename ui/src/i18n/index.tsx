// UI language runtime: the provider loads the catalog for the shell's language and follows bw://language.
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { api } from '../bridge'
import type { Api, I18nState } from '../bridge/types'
import { en, setCurrentT, translate, translatePlural, type Catalog, type Lang, type T, type TN } from './core'

export * from './core'

// en is bundled through core; banned.json is a word list for checks, not a catalog
const loaders = import.meta.glob<{ default: Catalog }>(['../../../locales/*.json', '!../../../locales/en.json', '!../../../locales/banned.json'])

/** The languages with a catalog file to load (every language but English). */
export const LOADABLE: string[] = Object.keys(loaders)
  .map((p) => p.replace(/^.*\/(.+)\.json$/, '$1'))
  .sort()

/** English is bundled; other catalogs load on demand. A catalog that fails to load means English. */
export async function loadCatalog(lang: Lang): Promise<Catalog> {
  if (lang === 'en') return en
  const load = loaders[`../../../locales/${lang}.json`]
  if (!load) return {}
  try {
    return (await load()).default
  } catch {
    return {}
  }
}

/**
 * Calls apply with the shell's language now and on every bw://language. Subscribes first; once an
 * event has arrived, the answer to the first i18nGet is stale and is dropped.
 */
export function followLanguage(bridge: Pick<Api, 'i18nGet' | 'on'>, apply: (s: I18nState) => void, ask = true): () => void {
  let heard = false
  const off = bridge.on('bw://language', (s) => {
    heard = true
    apply(s)
  })
  if (ask)
    bridge.i18nGet().then(
      (s) => !heard && apply(s),
      () => !heard && apply({ setting: 'system', lang: 'en' }),
    )
  return off
}

export function applyLang(doc: { documentElement: { lang: string } }, lang: Lang): void {
  doc.documentElement.lang = lang
}

export interface I18n {
  lang: Lang
  setting: string
  t: T
  tn: TN
  setLanguage(setting: string): Promise<void>
}

type Loaded = I18nState & { catalog: Catalog }

/** Outside a provider (static renders of single components in tests): English. */
const ENGLISH: I18n = {
  lang: 'en',
  setting: 'system',
  t: (key, vars) => translate({}, en, key, vars),
  tn: (key, n, vars) => translatePlural('en', {}, en, key, n, vars),
  setLanguage: async () => {},
}

const Ctx = createContext<I18n>(ENGLISH)

/**
 * Renders nothing until the catalog is in, so English does not flash first.
 * `initial` skips the first load (static renders and tests).
 */
export function I18nProvider({ children, initial }: { children: ReactNode; initial?: Loaded }) {
  const [state, setState] = useState<Loaded | null>(initial ?? null)
  // a slower, older load must not overwrite a newer one
  const seq = useRef(0)

  const load = useCallback(async (s: I18nState) => {
    const mine = ++seq.current
    const catalog = await loadCatalog(s.lang)
    if (mine === seq.current) setState({ setting: s.setting, lang: s.lang, catalog })
  }, [])

  useEffect(() => {
    return followLanguage(api, (s) => void load(s), !initial)
    // initial only matters on mount
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [load])

  const lang = state?.lang
  useEffect(() => {
    if (lang) applyLang(document, lang)
  }, [lang])

  const setLanguage = useCallback(async (setting: string) => load(await api.i18nSet(setting)), [load])

  const value = useMemo(() => {
    if (!state) return null
    const { lang, setting, catalog } = state
    const v: I18n = {
      lang,
      setting,
      t: (key, vars) => translate(catalog, en, key, vars),
      tn: (key, n, vars) => translatePlural(lang, catalog, en, key, n, vars),
      setLanguage,
    }
    return v
  }, [state, setLanguage])

  useEffect(() => {
    if (value) setCurrentT(value.t)
  }, [value])

  if (!value) return null
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>
}

export function useI18n(): I18n {
  return useContext(Ctx)
}

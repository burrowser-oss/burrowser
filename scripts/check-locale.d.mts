// Types for check-locale.mjs, so TypeScript tests can import it.
export interface Problem {
  kind: string
  key: string
  message: string
}

export const LANGS: string[]
export const LOCALES_DIR: string
export function pluralCategories(lang: string): string[]
export function pluralBases(en: Record<string, string>): Set<string>
export function expectedKeys(lang: string, en: Record<string, string>): Map<string, string[]>
export function duplicateKeys(text: string): string[]
export function checkCatalog(args: {
  lang: string
  text: string
  en: Record<string, string>
  banned?: string[]
  complete?: boolean
}): Problem[]
export function checkLocaleFile(lang: string, opts?: { dir?: string; complete?: boolean }): Problem[]
export function formatProblems(lang: string, problems: Problem[]): string
export function main(argv?: string[], out?: Pick<Console, 'log' | 'error'>): number

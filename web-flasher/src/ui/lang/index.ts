import { createContext } from 'preact'
import { useContext } from 'preact/hooks'
import type en from './en.json'

export interface Tree {
  [key: string]: string | Tree
}

export type Forms = Record<'one' | 'few' | 'many' | 'other', string>

type Leaves<T> = { [K in keyof T & string]: T[K] extends string ? K : `${K}.${Leaves<T[K]>}` }[keyof T & string]
type Plurals<T> = { [K in keyof T & string]: T[K] extends string ? never : T[K] extends Forms ? K : `${K}.${Plurals<T[K]>}` }[keyof T & string]

export type Key = Leaves<typeof en>
export type PluralKey = Plurals<typeof en>
export type Params = Record<string, string | number>

export const FALLBACK = 'en'
const STORED = 'opendot.language'

const files = import.meta.glob<Tree>('./*.json', { eager: true, import: 'default' })

export const languages: Record<string, Tree> = Object.fromEntries(Object.entries(files).map(([path, tree]) => [path.slice(2, -5), tree]))

export const lookup = (tree: Tree | undefined, key: string): string | Tree | undefined =>
  key.split('.').reduce<string | Tree | undefined>((node, part) => (typeof node === 'object' ? node[part] : undefined), tree)

const fill = (text: string, params: Params): string => text.replace(/\{([a-z]+)\}/g, (whole, name: string) => String(params[name] ?? whole))

export const translate = (code: string, key: string, params: Params = {}): string => {
  const found = lookup(languages[code], key) ?? lookup(languages[FALLBACK], key)
  return typeof found === 'string' ? fill(found, params) : key
}

export const plural = (code: string, key: string, count: number, params: Params = {}): string =>
  translate(code, `${key}.${new Intl.PluralRules(code).select(count)}`, { ...params, n: count })

export const pickLanguage = (available: string[], given: string | null, saved: string | null, preferred: readonly string[]): string => {
  for (const wanted of [given, saved, ...preferred]) {
    const base = wanted?.toLowerCase().split('-')[0]
    const found = base === 'cz' ? 'cs' : base
    if (found && available.includes(found)) return found
  }
  return FALLBACK
}

export const savedLanguage = (): string | null => {
  try {
    return localStorage.getItem(STORED)
  } catch {
    return null
  }
}

export const saveLanguage = (code: string): void => {
  try {
    localStorage.setItem(STORED, code)
  } catch {
    return
  }
}

export const initialLanguage = (given: string | null): string =>
  pickLanguage(Object.keys(languages), given, savedLanguage(), typeof navigator === 'undefined' ? [] : navigator.languages)

export interface Lang {
  code: string
  t(key: Key, params?: Params): string
  n(key: PluralKey, count: number, params?: Params): string
  set(code: string): void
}

export const langFor = (code: string, set: (code: string) => void): Lang => ({
  code,
  t: (key, params) => translate(code, key, params),
  n: (key, count, params) => plural(code, key, count, params),
  set,
})

export const LangContext = createContext<Lang>(langFor(FALLBACK, () => {}))

export const useLang = (): Lang => useContext(LangContext)

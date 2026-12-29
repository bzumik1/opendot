import { readdirSync, readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { describe, expect, test } from 'vitest'

const root = fileURLToPath(new URL('../..', import.meta.url))
const read = (path: string): string => readFileSync(`${root}/${path}`, 'utf8')
const under = (folder: string): string[] =>
  readdirSync(`${root}/${folder}`, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => `${entry.parentPath}/${entry.name}`.slice(root.length).replace(/^\//, ''))

const theme = read('src/ui/style.css')
const vars = Object.fromEntries([...theme.matchAll(/^ {2}--([a-z-]+): (#[0-9a-f]{6});$/gm)].map((found) => [found[1] as string, found[2] as string]))

const channel = (value: number): number => (value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4)
const luminance = (hex: string): number => {
  const [r, g, b] = [1, 3, 5].map((at) => channel(parseInt(hex.slice(at, at + 2), 16) / 255)) as [number, number, number]
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}
const ratio = (a: string, b: string): number => {
  const [light, dark] = [luminance(vars[a] as string), luminance(vars[b] as string)].sort((p, q) => q - p) as [number, number]
  return (light + 0.05) / (dark + 0.05)
}

const SURFACES = ['bg', 'panel', 'raised', 'code']

const TEXT: [string, string[]][] = [
  ['fg', SURFACES],
  ['bright', [...SURFACES, 'line']],
  ['muted', SURFACES],
  ['accent', SURFACES],
  ['ok', SURFACES],
  ['warn', SURFACES],
  ['bad', SURFACES],
  ['accent-fg', ['accent', 'accent-hover', 'accent-deep', 'orange', 'ok', 'warn']],
  ['alarm-fg', ['alarm']],
]

const MARKS: [string, string[]][] = [
  ['edge', SURFACES],
  ['muted', SURFACES],
  ['accent', [...SURFACES, 'off']],
  ['accent-hover', SURFACES],
  ['accent-deep', SURFACES],
  ['orange', SURFACES],
  ['ok', SURFACES],
  ['bad', SURFACES],
]

const pairs = (list: [string, string[]][]): [string, string][] => list.flatMap(([front, backs]) => backs.map((back) => [front, back] as [string, string]))

describe('colours', () => {
  test.each(pairs(TEXT))('text %s on %s reaches 4.5:1', (front, back) => {
    expect(ratio(front, back)).toBeGreaterThanOrEqual(4.5)
  })

  test.each(pairs(MARKS))('mark %s on %s reaches 3:1', (front, back) => {
    expect(ratio(front, back)).toBeGreaterThanOrEqual(3)
  })

  test('every colour of a style sheet is one of the named ones', () => {
    for (const file of under('src').filter((name) => name.endsWith('.css'))) {
      const rest = read(file).replace(/^ {2}--[a-z-]+: #[0-9a-f]{6};$/gm, '')
      expect(rest.match(/#[0-9a-f]{3,8}\b/gi), file).toBeNull()
      for (const [, name] of rest.matchAll(/var\(--([a-z-]+)/g)) expect([...Object.keys(vars), 'mono', 'step'], `${file} ${name}`).toContain(name)
    }
  })

  test('checkboxes and radio buttons are drawn from the palette', () => {
    const boxes = "input[type='checkbox'],\ninput[type='radio'] {"
    const rule = (start: string): string => theme.slice(theme.indexOf(`\n${start}`) + 1, theme.indexOf('}', theme.indexOf(`\n${start}`)))
    expect(rule(boxes)).toContain('appearance: none')
    expect(rule(boxes)).toContain('solid var(--edge)')
    expect(rule(boxes)).toContain('background: var(--code)')
    expect(rule("input[type='checkbox']:checked,")).toContain('background: var(--accent)')
    for (const mark of ["input[type='checkbox']:checked::before {", "input[type='radio']:checked::before {"]) expect(rule(mark)).toContain('background: var(--accent-fg)')
    expect(theme).toContain('@media (forced-colors: active)')
    expect(ratio('edge', 'code')).toBeGreaterThanOrEqual(3)
    expect(ratio('accent-fg', 'accent')).toBeGreaterThanOrEqual(3)
  })

  test('text fields and state marks have a visible border', () => {
    const sheet = read('src/ui/simple/simple.css')
    for (const selector of ['.entry input', '.demo-body select', '.flow .square']) {
      const rule = new RegExp(`\\n${selector.replace(/\./g, '\\.')} \\{[^}]*\\}`).exec(sheet)?.[0]
      expect(rule, selector).toContain('solid var(--edge)')
    }
  })

  test('nothing of the old palette is left', () => {
    const old = /#(bb9af7|1a1b26|16161e|1f2335|292e42|3b4261|c0caf5|8088b0|565f89|2f3549|7aa2f7|8fb1fa)|--purple/i
    for (const file of [...under('src'), ...under('public'), 'index.html']) expect(read(file), file).not.toMatch(old)
  })
})

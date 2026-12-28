import { expect, type Page } from '@playwright/test'

export const structure = async (page: Page, steps = true): Promise<string[]> =>
  page.evaluate((steps) => {
    const problems: string[] = []
    const name = (node: Element): string => {
      const label = node.getAttribute('aria-label')
      if (label && label.trim()) return label.trim()
      const by = node.getAttribute('aria-labelledby')
      if (by) {
        const text = by.split(/\s+/).map((id) => document.getElementById(id)?.textContent ?? '').join(' ').trim()
        if (text) return text
      }
      const id = node.getAttribute('id')
      if (id) {
        const found = document.querySelector(`label[for="${CSS.escape(id)}"]`)
        if (found?.textContent?.trim()) return found.textContent.trim()
      }
      const wrapping = node.closest('label')
      if (wrapping?.textContent?.trim()) return wrapping.textContent.trim()
      return (node.textContent ?? '').trim()
    }
    if (!['en', 'cs'].includes(document.documentElement.lang)) problems.push('html lang is not en or cs')
    if (!document.title.trim()) problems.push('no title')
    if (document.querySelectorAll('h1').length !== 1) problems.push(`h1 count ${document.querySelectorAll('h1').length}`)
    if (document.querySelectorAll('header, [role=banner]').length < 1) problems.push('no banner')
    if (steps !== document.querySelectorAll('nav').length > 0) problems.push(steps ? 'no nav' : 'nav shown')
    if (document.querySelectorAll('main').length !== 1) problems.push('main count')
    if (document.querySelectorAll('footer, [role=contentinfo]').length < 1) problems.push('no contentinfo')
    let level = 0
    for (const heading of document.querySelectorAll('h1,h2,h3,h4,h5,h6')) {
      const next = Number(heading.tagName.slice(1))
      if (level !== 0 && next > level + 1) problems.push(`heading jump ${level} to ${next}: ${heading.textContent}`)
      level = next
      if (!(heading.textContent ?? '').trim()) problems.push('empty heading')
    }
    const ids = [...document.querySelectorAll('[id]')].map((node) => node.id)
    for (const id of new Set(ids.filter((value, index) => ids.indexOf(value) !== index))) problems.push(`duplicate id ${id}`)
    for (const control of document.querySelectorAll('input:not([type=hidden]), select, textarea')) {
      if (!name(control)) problems.push(`control without a name: ${control.outerHTML.slice(0, 80)}`)
    }
    for (const button of document.querySelectorAll('button, [role=button]')) {
      if (!name(button)) problems.push(`button without a name: ${button.outerHTML.slice(0, 80)}`)
    }
    for (const link of document.querySelectorAll('a[href]')) {
      if (!name(link)) problems.push('link without a name')
    }
    for (const image of document.querySelectorAll('img')) {
      if (!image.hasAttribute('alt')) problems.push('image without alt')
    }
    for (const reference of document.querySelectorAll('[aria-labelledby],[aria-describedby]')) {
      for (const attribute of ['aria-labelledby', 'aria-describedby']) {
        for (const id of (reference.getAttribute(attribute) ?? '').split(/\s+/).filter(Boolean)) {
          if (!document.getElementById(id)) problems.push(`${attribute} points to a missing id ${id}`)
        }
      }
    }
    if (document.querySelectorAll('[style]:not([style=""])').length > 0) problems.push('inline style attribute')
    if (document.querySelectorAll('script:not([src])').length > 0) problems.push('inline script')
    return problems
  }, steps)

export const focusOnTitle = async (page: Page): Promise<void> => {
  await expect.poll(() => page.evaluate(() => document.activeElement?.id ?? ''), { timeout: 5000 }).toBe('stage-title')
}

const channel = (value: number): number => {
  const v = value / 255
  return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
}

const luminance = (hex: string): number => {
  const digits = hex.slice(1)
  const full = digits.length === 3 ? digits.replace(/./g, (c) => c + c) : digits
  const n = parseInt(full, 16)
  return 0.2126 * channel((n >> 16) & 255) + 0.7152 * channel((n >> 8) & 255) + 0.0722 * channel(n & 255)
}

export const ratio = (a: string, b: string): number => {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p) as [number, number]
  return (x + 0.05) / (y + 0.05)
}

const PAIRS: [string, string][] = [
  ['--fg', '--bg'], ['--fg', '--panel'], ['--muted', '--bg'], ['--muted', '--panel'], ['--accent', '--bg'], ['--accent', '--panel'],
  ['--accent-fg', '--accent'], ['--alarm-fg', '--alarm'], ['--ok', '--bg'], ['--ok', '--panel'], ['--bad', '--panel'], ['--warn', '--panel'], ['--fg', '--code'],
]

export const contrast = async (page: Page): Promise<string[]> => {
  const values = await page.evaluate((pairs) => {
    const style = getComputedStyle(document.documentElement)
    const names = [...new Set(pairs.flat())]
    return Object.fromEntries(names.map((name) => [name, style.getPropertyValue(name).trim()]))
  }, PAIRS)
  const failures: string[] = []
  for (const [a, b] of PAIRS) {
    const [x, y] = [values[a], values[b]]
    if (!x || !y || !/^#([0-9a-f]{3}|[0-9a-f]{6})$/i.test(x) || !/^#([0-9a-f]{3}|[0-9a-f]{6})$/i.test(y)) {
      failures.push(`${a}/${b} not a hex colour: ${x} ${y}`)
      continue
    }
    const value = ratio(x, y)
    if (value < 4.5) failures.push(`${a} on ${b} is ${value.toFixed(2)}`)
  }
  return failures
}

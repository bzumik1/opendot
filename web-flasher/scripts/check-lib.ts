import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'

export type Target = 'hosted' | 'companion'

export interface ReleasePlan {
  device: { serial: { vendor: number; product: number } }
  releaseKeys: string[]
  usb: Record<'loader' | 'installer', { vendorId: number; productId: number }>
}

const TEST_VENDOR = 0x1209
const LAST_TEST_PRODUCT = 0x0010
const INSTALLED = { vendor: 0x0525, product: 0xa4a7 }
const PARTS = ['loader', 'installer'] as const

export const releaseSwitch = (value: string | undefined): boolean => {
  if (value !== undefined && value !== '0' && value !== '1') throw new Error('OPENDOT_RELEASE must be 0 or 1')
  return value === '1'
}

export const releaseProblems = (plan: ReleasePlan, release: boolean): string[] => {
  const problems = PARTS.filter((part) =>
    [INSTALLED, plan.device.serial].some(
      (id) => plan.usb[part].vendorId === id.vendor && plan.usb[part].productId === id.product,
    ),
  ).map((part) => `the USB numbers of the ${part} are those of the installed system`)
  if (!release && plan.releaseKeys.length === 0) return problems
  return problems.concat(
    PARTS.filter(
      (part) => plan.usb[part].vendorId === TEST_VENDOR && plan.usb[part].productId <= LAST_TEST_PRODUCT,
    ).map((part) => `the USB numbers of the ${part} are for private tests and must not be in a release`),
  )
}

const TEXT = /\.(?:html?|js|mjs|css|json|svg|txt|webmanifest|xml)$/i
const NAMESPACES = [
  'http://www.w3.org/2000/svg',
  'http://www.w3.org/1999/xhtml',
  'http://www.w3.org/1999/xlink',
  'http://www.w3.org/1998/Math/MathML',
  'http://www.w3.org/XML/1998/namespace',
  'http://www.w3.org/2000/xmlns/',
]
const URL_PATTERN = /\b(?:https?|wss?):\/\/[^\s"'`)<>\\,;]*/gi
const LOCAL = /^(?:http|ws):\/\/127\.0\.0\.1(?::[0-9]{1,5}|:\$\{[^}]*\})?(?:\/[^\s]*)?$/
const ISSUES = 'https://github.com/bzumik1/opendot/issues/new'
const NAMES =
  /fonts\.googleapis|fonts\.gstatic|use\.typekit|cdn\.|jsdelivr|unpkg\.|cdnjs|googletagmanager|google-analytics|googleapis|gtag\(|plausible|segment\.(?:com|io)|(?<![a-z])sentry|hotjar|mixpanel|matomo|posthog|amplitude|analytics\./i
const NETWORK = /\bfetch\s*\(|XMLHttpRequest|\bWebSocket\b|sendBeacon|EventSource|\bimport\s*\(\s*["'`]https?:/
const RELEASE = /\bfetch\s*\(\s*`release\/\$\{/
const EVAL = /\beval\s*\(|\bnew\s+Function\s*\(/
const REQUIRED = [
  "default-src 'none'",
  "script-src 'self'",
  "style-src 'self'",
  "connect-src 'self'",
  "object-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
  "require-trusted-types-for 'script'",
]

const walk = (dir: string): string[] =>
  readdirSync(dir).flatMap((name) => {
    const path = join(dir, name)
    return statSync(path).isDirectory() ? walk(path) : [path]
  })

export const checkDist = (dir: string, target: Target): string[] => {
  const problems: string[] = []
  const fail = (file: string, text: string): void => {
    problems.push(`${relative(dir, file) || file}: ${text}`)
  }
  let files: string[]
  try {
    files = walk(dir)
  } catch {
    return [`${dir}: the build output is missing`]
  }
  const loads = files.filter((file) => target === 'hosted' && /\.(?:js|mjs)$/i.test(file) && RELEASE.test(readFileSync(file, 'utf8')))
  if (loads.length > 1) problems.push(`${dir}: the release is loaded in more than one place`)
  const html = files.filter((file) => /\.html?$/i.test(file))
  if (!files.some((file) => relative(dir, file) === 'index.html')) problems.push(`${dir}: index.html is missing`)
  for (const file of files) {
    if (/\.map$/i.test(file)) fail(file, 'source map file')
    if (/\.(?:woff2?|ttf|otf|eot)$/i.test(file)) fail(file, 'font file')
    if (!TEXT.test(file)) continue
    const body = readFileSync(file, 'utf8')
    if (/sourceMappingURL/.test(body)) fail(file, 'source map reference')
    for (const found of body.match(URL_PATTERN) ?? []) {
      if (NAMESPACES.some((space) => found === space || found.startsWith(space))) continue
      if (LOCAL.test(found) || found === ISSUES) continue
      fail(file, `network address ${found.slice(0, 80)}`)
    }
    if (/(?:src|href|action|data)\s*=\s*["']?\/\/[^/\s]/i.test(body)) fail(file, 'protocol-relative address')
    if (/url\(\s*["']?(?:https?:)?\/\//i.test(body)) fail(file, 'remote address in css')
    const name = NAMES.exec(body)
    if (name) fail(file, `external service name ${name[0]}`)
    if (/\.(?:js|mjs)$/i.test(file) && EVAL.test(body)) fail(file, 'eval or Function constructor')
    if (target === 'hosted' && /\.(?:js|mjs|html?)$/i.test(file)) {
      const net = NETWORK.exec(/\.html?$/i.test(file) ? body : body.replace(RELEASE, ''))
      if (net) fail(file, `network API ${net[0]} in the hosted build`)
    }
  }
  for (const file of html) {
    const body = readFileSync(file, 'utf8')
    for (const tag of body.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
      const attributes = tag[1] ?? ''
      if (!/\bsrc\s*=/.test(attributes) || (tag[2] ?? '').trim() !== '') fail(file, 'inline script')
      if (/type\s*=\s*["']?importmap/i.test(attributes)) fail(file, 'import map')
    }
    if (/<style\b/i.test(body)) fail(file, 'inline style element')
    if (/\sstyle\s*=/i.test(body)) fail(file, 'inline style attribute')
    if (/\son[a-z]+\s*=/i.test(body)) fail(file, 'inline event handler')
    if (/javascript:/i.test(body)) fail(file, 'javascript: address')
    const meta = /<meta\b[^>]*http-equiv\s*=\s*["']?content-security-policy["']?[^>]*>/i.exec(body)
    if (target === 'hosted') {
      if (!meta) {
        fail(file, 'content security policy is missing')
        continue
      }
      const content = /content\s*=\s*"([^"]*)"/i.exec(meta[0])?.[1] ?? ''
      const missing = REQUIRED.filter((rule) => !content.split(';').map((part) => part.trim()).includes(rule))
      if (missing.length > 0) fail(file, `content security policy lacks ${missing.join(', ')}`)
      if (/unsafe-|\*|https?:|data:|blob:/i.test(content.replace(/img-src[^;]*/i, ''))) fail(file, 'content security policy is too open')
    } else if (meta) fail(file, 'the companion build must not carry a meta policy')
  }
  for (const file of files.filter((name) => /\.css$/i.test(name))) {
    if (/@import/i.test(readFileSync(file, 'utf8'))) fail(file, 'css import')
  }
  return problems
}

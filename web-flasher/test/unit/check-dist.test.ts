import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'
import { checkDist, releaseProblems } from '../../scripts/check-lib'
import { HOSTED_CSP } from '../../scripts/config'
import { plan } from '../../src/core/plan'

const dirs: string[] = []
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
})

const page = (head = '', body = '', csp: string | null = HOSTED_CSP): string =>
  `<!doctype html><html><head>${csp ? `<meta http-equiv="Content-Security-Policy" content="${csp}">` : ''}<script type="module" src="./assets/app.js"></script>${head}</head><body>${body}</body></html>`

const make = (files: Record<string, string>): string => {
  const dir = mkdtempSync(join(tmpdir(), 'check-dist-'))
  dirs.push(dir)
  for (const [name, data] of Object.entries(files)) {
    mkdirSync(join(dir, name, '..'), { recursive: true })
    writeFileSync(join(dir, name), data)
  }
  return dir
}

const clean = { 'index.html': page(), 'assets/app.js': 'console.log(1)', 'assets/app.css': 'a{color:red}' }
const problems = (files: Record<string, string>, target: 'hosted' | 'companion' = 'hosted'): string[] => checkDist(make({ ...clean, ...files }), target)
const companion = (files: Record<string, string> = {}) => problems({ 'index.html': page('', '', null), ...files }, 'companion')

describe('release check of the USB numbers', () => {
  const free = { vendorId: 0x1209, productId: 0xbee1 }

  test('the development build may carry the test numbers, a release may not', () => {
    expect(releaseProblems({ releaseKeys: [], usb: plan.usb }, false)).toEqual([])
    expect(releaseProblems({ releaseKeys: ['00'], usb: plan.usb }, false)).toHaveLength(2)
    expect(releaseProblems({ releaseKeys: [], usb: plan.usb }, true)).toHaveLength(2)
  })

  test('one test number is enough to stop a release', () => {
    expect(releaseProblems({ releaseKeys: ['00'], usb: { loader: free, installer: plan.usb.installer } }, false)).toHaveLength(1)
    expect(releaseProblems({ releaseKeys: ['00'], usb: { loader: plan.usb.loader, installer: free } }, false)).toHaveLength(1)
    expect(releaseProblems({ releaseKeys: ['00'], usb: { loader: free, installer: free } }, false)).toEqual([])
  })

  test('the plan as it is now can be built', () => {
    expect(releaseProblems(plan, false)).toEqual([])
  })
})

describe('dist checker', () => {
  test('a clean build passes in both targets', () => {
    expect(problems({})).toEqual([])
    expect(companion()).toEqual([])
  })

  test('source maps and fonts are found', () => {
    expect(problems({ 'assets/app.js.map': '{}' }).join()).toContain('map')
    expect(problems({ 'assets/app.js': 'x\n//# sourceMappingURL=app.js.map' }).join()).toContain('map')
    expect(problems({ 'assets/f.woff2': 'x' }).join()).toContain('font')
  })

  test('remote addresses are found, local and namespace ones are not', () => {
    expect(problems({ 'assets/app.js': 'fetch("https://example.org/x")' })).not.toEqual([])
    expect(problems({ 'assets/app.js': 'new WebSocket("wss://example.org")' })).not.toEqual([])
    expect(problems({ 'assets/app.css': 'a{background:url(https://example.org/x.png)}' })).not.toEqual([])
    expect(problems({ 'assets/app.css': 'a{background:url(//example.org/x.png)}' })).not.toEqual([])
    expect(problems({ 'index.html': page('', '<img src="//example.org/a">') })).not.toEqual([])
    expect(problems({ 'assets/app.js': 'x="http://www.w3.org/2000/svg"' })).toEqual([])
    expect(companion({ 'assets/app.js': 'x=`http://127.0.0.1:${p}/api`;y="ws://127.0.0.1:8080/a"' })).toEqual([])
    expect(companion({ 'assets/app.js': 'x="http://127.0.0.2/api"' })).not.toEqual([])
  })

  test('services that phone home are found by name', () => {
    for (const name of ['googleapis', 'cdnjs', 'jsdelivr', 'unpkg.com', 'google-analytics', 'sentry.io', '@sentry/browser', '__SENTRY__']) {
      expect(problems({ 'assets/app.js': `var s="${name}"` }), name).not.toEqual([])
    }
    expect(problems({ 'assets/app.js': 'item.webkitGetAsEntry()' })).toEqual([])
  })

  test('eval and new Function are found', () => {
    expect(problems({ 'assets/app.js': 'eval("1")' })).not.toEqual([])
    expect(problems({ 'assets/app.js': 'new Function("return 1")' })).not.toEqual([])
  })

  test('the hosted build may not hold network code, the companion may', () => {
    for (const code of ['fetch("/x")', 'new XMLHttpRequest()', 'new WebSocket("ws://127.0.0.1")', 'navigator.sendBeacon("/")', 'new EventSource("/")']) {
      expect(problems({ 'assets/app.js': code }), code).not.toEqual([])
      expect(companion({ 'assets/app.js': code }), code).toEqual([])
    }
  })

  test('html with inline code or styles is found', () => {
    for (const html of [
      page('<script>alert(1)</script>'), page('<style>a{}</style>'), page('', '<p style="x:y">'), page('', '<a onclick="x()">'),
      page('', '<a href="javascript:x()">'), page('<script type="importmap">{}</script>'),
    ]) {
      expect(problems({ 'index.html': html }), html).not.toEqual([])
    }
  })

  test('the meta policy is required for hosted, forbidden for the companion, and may not be loose', () => {
    expect(problems({ 'index.html': page('', '', null) })).not.toEqual([])
    expect(problems({ 'index.html': page('', '', HOSTED_CSP.replace("connect-src 'none'", "connect-src *")) })).not.toEqual([])
    expect(problems({ 'index.html': page('', '', HOSTED_CSP.replace("script-src 'self'", "script-src 'self' 'unsafe-inline'")) })).not.toEqual([])
    expect(problems({ 'index.html': page('', '', HOSTED_CSP.replace("; require-trusted-types-for 'script'", '')) })).not.toEqual([])
    expect(companion({ 'index.html': page() })).not.toEqual([])
  })

  test('css imports and a missing page are found', () => {
    expect(problems({ 'assets/app.css': '@import "x.css";' })).not.toEqual([])
    const dir = make({ 'assets/app.js': '1' })
    expect(checkDist(dir, 'hosted').join()).toContain('index.html')
  })
})

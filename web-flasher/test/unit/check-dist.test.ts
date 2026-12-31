import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'
import { checkDist } from '../../scripts/check-lib'
import { HOSTED_CSP } from '../../scripts/config'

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

  test('the address for new issues of this project passes, and nothing close to it', () => {
    const issues = ['https:', '', 'github.com', 'bzumik1', 'opendot', 'issues', 'new'].join('/')
    expect(problems({ 'assets/app.js': `"${issues}"` })).toEqual([])
    expect(companion({ 'assets/app.js': `"${issues}"` })).toEqual([])
    for (const other of [`${issues}/x`, `${issues}?body=x`, `${issues}.example.org`, issues.replace('bzumik1', 'other'), issues.replace('https', 'http'), issues.replace('github.com', 'github.com.example.org'), issues.replace('/issues/new', '')]) {
      expect(problems({ 'assets/app.js': `"${other}"` }), other).not.toEqual([])
      expect(companion({ 'assets/app.js': `"${other}"` }), other).not.toEqual([])
    }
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

  test('the hosted build loads the files of the release from beside the page, in one place and nothing else', () => {
    const release = 'fetch(`release/${name}`,{redirect:"error"})'
    expect(problems({ 'assets/app.js': release })).toEqual([])
    for (const code of [`${release};${release}`, `${release};fetch(x)`, 'fetch(`../release/${name}`)', 'fetch(`release`)', 'fetch(`${base}release/${name}`)', 'fetch("release/x")', 'fetch(`//release/${name}`)']) {
      expect(problems({ 'assets/app.js': code }), code).not.toEqual([])
    }
    expect(problems({ 'assets/app.js': release, 'assets/more.js': release })).not.toEqual([])
    expect(problems({ 'index.html': page('', release) })).not.toEqual([])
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
    expect(problems({ 'index.html': page('', '', HOSTED_CSP.replace("connect-src 'self'", 'connect-src *')) })).not.toEqual([])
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

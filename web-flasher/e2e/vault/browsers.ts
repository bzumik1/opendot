import { chromium, firefox, type BrowserContext, type BrowserType } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import type { AddressInfo } from 'node:net'
import { extname, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'

export type Kind = 'chromium' | 'firefox'

export const KINDS: Kind[] = ['chromium', 'firefox']

const TYPES: Record<string, BrowserType> = { chromium, firefox }
const wanted = process.env.OPENDOT_VAULT_BROWSERS?.split(',')

export const absent = (kind: Kind): string | null => {
  if (wanted) return wanted.includes(kind) ? null : 'it is not in OPENDOT_VAULT_BROWSERS'
  return process.env.CI || existsSync(TYPES[kind]!.executablePath()) ? null : 'it is not installed'
}

const firefoxHome = fileURLToPath(new URL('../../node_modules/.testkit/firefox-home', import.meta.url))

export const removeFirefoxHome = (): void => {
  if (!existsSync(firefoxHome)) return
  if (process.platform === 'darwin') execFileSync('chmod', ['-R', '-N', firefoxHome])
  rmSync(firefoxHome, { recursive: true, force: true })
}

export const launch = (kind: Kind, profile: string, baseURL: string | undefined): Promise<BrowserContext> => {
  mkdirSync(firefoxHome, { recursive: true })
  return TYPES[kind]!.launchPersistentContext(profile, {
    baseURL,
    acceptDownloads: true,
    permissions: [],
    ...(kind === 'firefox' ? { env: { ...(process.env as Record<string, string>), CFFIXED_USER_HOME: firefoxHome } } : {}),
  })
}

export const limitFirefoxStorage = (profile: string, kilobytes: number): void => {
  mkdirSync(profile, { recursive: true })
  writeFileSync(join(profile, 'user.js'), `user_pref("dom.quotaManager.temporaryStorage.fixedLimit", ${kilobytes});\n`)
}

export interface Process {
  pid: number
  parent: number
  resident: number
  command: string
}

export const processes = (): Process[] =>
  execFileSync('ps', ['-axww', '-o', 'pid=,ppid=,rss=,command='], { encoding: 'utf8', maxBuffer: 1 << 26 })
    .split('\n')
    .flatMap((line) => {
      const found = /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/.exec(line)
      return found ? [{ pid: Number(found[1]), parent: Number(found[2]), resident: Number(found[3]) * 1024, command: found[4] as string }] : []
    })

export const startedBrowser = (profile: string): number => {
  const mine = processes().filter(({ parent, command }) => parent === process.pid && command.includes(profile))
  if (mine.length !== 1) throw new Error(`${mine.length} browser processes of this test use the profile`)
  return mine[0]!.pid
}

export const family = (root: number, all = processes()): Process[] => {
  const found = all.filter(({ pid }) => pid === root)
  for (let i = 0; i < found.length; i++) found.push(...all.filter(({ parent }) => parent === found[i]!.pid))
  return found
}

export interface ForgettingServer {
  url: string
  close(): Promise<void>
}

export const forgettingServer = async (): Promise<ForgettingServer> => {
  const root = fileURLToPath(new URL('../../dist-test/hosted/', import.meta.url))
  const types: Record<string, string> = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' }
  const server = createServer(async (request, response) => {
    const path = normalize(new URL(request.url ?? '/', 'http://127.0.0.1').pathname)
    if (path === '/forget') {
      response.writeHead(200, { 'content-type': 'text/plain', 'clear-site-data': '"storage"', 'cache-control': 'no-store' }).end('forgotten')
      return
    }
    try {
      const data = await readFile(join(root, path))
      response.writeHead(200, { 'content-type': types[extname(path)] ?? 'application/octet-stream' }).end(data)
    } catch {
      response.writeHead(404).end('not found')
    }
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    close: () => new Promise<void>((resolve) => {
      server.closeAllConnections()
      server.close(() => resolve())
    }),
  }
}

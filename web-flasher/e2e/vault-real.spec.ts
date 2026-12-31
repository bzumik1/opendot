import { expect, test, type BrowserContext, type Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { closeSync, mkdirSync, openSync, readFileSync, readSync, rmSync, statfsSync, statSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { build } from 'vite'
import { makeConfig } from '../scripts/config'
import { TEST_KEY } from '../testkit/web-release'
import type { Lab } from './gate/real/page'
import { absent, family, KINDS, launch, removeFirefoxHome, startedBrowser, type Process } from './vault/browsers'

const GB = 1e9
const MB = 1e6
const NEEDED = 17 * GB
const FLOOR = 13 * GB

const local = (path: string): string => fileURLToPath(new URL(path, import.meta.url))

const free = (): number => {
  const { bavail, bsize } = statfsSync(local('.'))
  return bavail * bsize
}

const fileSha = (path: string): string => {
  const hash = createHash('sha256')
  const block = Buffer.alloc(1 << 22)
  const file = openSync(path, 'r')
  try {
    for (let length = readSync(file, block); length > 0; length = readSync(file, block)) hash.update(block.subarray(0, length))
  } finally {
    closeSync(file)
  }
  return hash.digest('hex')
}

const roleOf = ({ command }: Process, root: boolean): string => {
  if (root) return 'browser'
  const chromium = /--type=([a-z-]+)/.exec(command)?.[1]
  if (chromium) return chromium
  return /plugin-container/.test(command) ? (command.trim().split(' ').at(-1) as string) : 'other'
}

interface Peak {
  total: number
  processes: number
  roles: Record<string, number>
  largest: number
}

const watched = (root: number, low: () => void) => {
  const peaks = new Map<string, Peak>()
  let step = 'page loaded'
  let lowest = free()
  const sample = (): void => {
    const space = free()
    lowest = Math.min(lowest, space)
    if (space < FLOOR) low()
    const found = family(root)
    const total = found.reduce((sum, one) => sum + one.resident, 0)
    const peak = peaks.get(step) ?? { total: 0, processes: 0, roles: {}, largest: 0 }
    for (const one of found) {
      const role = roleOf(one, one.pid === root)
      peak.roles[role] = Math.max(peak.roles[role] ?? 0, one.resident)
      peak.largest = Math.max(peak.largest, one.pid === root ? 0 : one.resident)
    }
    peak.total = Math.max(peak.total, total)
    peak.processes = Math.max(peak.processes, found.length)
    peaks.set(step, peak)
  }
  const timer = setInterval(sample, 1000)
  return {
    step: <T>(name: string, work: () => Promise<T>): Promise<{ value: T; seconds: number }> => {
      step = name
      sample()
      const started = Date.now()
      return work().then((value) => {
        sample()
        return { value, seconds: (Date.now() - started) / 1000 }
      })
    },
    stop: () => {
      clearInterval(timer)
      return { peaks, lowest }
    },
  }
}

const megabytes = (bytes: number): number => Math.round(bytes / MB)

test.describe('the backup of an Echo in real size', () => {
  test.skip(!process.env.OPENDOT_REAL_SIZE, 'set OPENDOT_REAL_SIZE=1 to run it')
  test.setTimeout(3600000)

  test.beforeAll(async () => {
    const plan = local('../node_modules/.testkit/real-plan.json')
    mkdirSync(local('../node_modules/.testkit'), { recursive: true })
    writeFileSync(plan, JSON.stringify({ ...JSON.parse(readFileSync(local('../shared/plan.json'), 'utf8')), releaseKeys: [TEST_KEY] }))
    await build(makeConfig({ target: 'hosted', root: local('gate/real'), outDir: local('../dist-test/hosted/real'), plan }))
  })

  test.afterAll(removeFirefoxHome)

  for (const kind of KINDS) {
    const missing = absent(kind)

    test(missing ? `${kind}, not run: ${missing}` : `${kind} saves it, takes it again, and macOS opens it without us`, async ({ baseURL }, testInfo) => {
      test.skip(missing !== null, missing ?? '')
      const before = free()
      expect(before, 'free space before the run').toBeGreaterThan(NEEDED)
      const profile = testInfo.outputPath('profile')
      const unpacked = testInfo.outputPath('unpacked')
      let context: BrowserContext | null = null
      let watch: ReturnType<typeof watched> | null = null
      const report: Record<string, unknown> = { browser: kind, freeBefore: megabytes(before) }
      try {
        context = await launch(kind, profile, baseURL)
        report.version = context.browser()?.version()
        const page = await context.newPage()
        const errors: string[] = []
        page.on('pageerror', (error) => errors.push(error.message))
        const load = async (on: Page): Promise<void> => {
          await on.goto('/real/index.html')
          await on.waitForFunction(() => 'lab' in window, null, { timeout: 0 })
        }
        await load(page)
        const opened = context
        watch = watched(startedBrowser(profile), () => void opened.close())
        const seconds: Record<string, number> = {}
        const step = async <T>(name: string, work: () => Promise<T>): Promise<T> => {
          const done = await watch!.step(name, work)
          seconds[name] = done.seconds
          return done.value
        }
        const lab = <K extends keyof Lab>(name: K) =>
          page.evaluate((key: keyof Lab) => (window as unknown as { lab: Record<keyof Lab, () => unknown> }).lab[key](), name as keyof Lab) as Promise<Awaited<ReturnType<Lab[K]>>>

        await step('open', () => lab('open'))
        const parts = await step('capture and seal', () => lab('read'))
        seconds.capture = parts.capture / 1000
        seconds.seal = parts.seal / 1000
        expect(await lab('gets')).toBe(134)
        await step('check', () => lab('check'))
        await step('recognise', () => lab('recognise'))
        const path = await step('save to the disk', async () => {
          const download = page.waitForEvent('download', { timeout: 0 })
          await lab('save')
          return (await download).path()
        })
        const size = statSync(path).size
        report.size = size
        await step('choose and digest', async () => {
          await page.locator('#chosen').setInputFiles(path)
          await lab('choose')
        })
        expect(await lab('flashed')).toBe(0)

        const sum = fileSha(path)
        await load(page)
        const hashed = await step('check and digest alone, after a reload', () => lab('hash'))
        expect(hashed).toEqual({ size, checked: sum, digest: sum })
        expect(errors).toEqual([])

        const listed = await step('tar -tf', async () => execFileSync('tar', ['-tf', path], { encoding: 'utf8' }).split('\n').filter(Boolean))
        mkdirSync(unpacked, { recursive: true })
        await step('tar -xf', async () => execFileSync('tar', ['-xf', path, '-C', unpacked]))
        const verdicts = await step('shasum -a 256 -c', async () =>
          execFileSync('shasum', ['-a', '256', '-c', 'SHA256SUMS'], { cwd: unpacked, encoding: 'utf8', maxBuffer: 1 << 24 }).split('\n').filter(Boolean))
        expect(verdicts.filter((line) => !line.endsWith(': OK'))).toEqual([])
        expect(verdicts).toHaveLength(listed.length - 1)
        report.entries = listed.length
        report.seconds = seconds
      } finally {
        const seen = watch?.stop()
        await context?.close().catch(() => {})
        rmSync(profile, { recursive: true, force: true })
        rmSync(unpacked, { recursive: true, force: true })
        if (seen) {
          report.freeLowest = megabytes(seen.lowest)
          report.freeAfter = megabytes(free())
          report.memory = Object.fromEntries([...seen.peaks].map(([name, peak]) => [name, {
            total: megabytes(peak.total),
            processes: peak.processes,
            largestChild: megabytes(peak.largest),
            byRole: Object.fromEntries(Object.entries(peak.roles).map(([role, bytes]) => [role, megabytes(bytes)])),
          }]))
        }
        console.log(JSON.stringify(report))
      }
    })
  }
})

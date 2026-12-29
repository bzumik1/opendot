import { chromium, expect, test as base, type BrowserContext, type Page } from '@playwright/test'
import { createHash } from 'node:crypto'
import { readFileSync, rmSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { checkDist } from '../scripts/check-lib'
import type { Lab, Outcome } from './vault/page'

const PIECES = 9

const test = base.extend({
  context: async ({}, use, testInfo) => {
    const profile = testInfo.outputPath('profile')
    const context = await chromium.launchPersistentContext(profile, { baseURL: testInfo.project.use.baseURL, acceptDownloads: true })
    await use(context)
    await context.close()
    rmSync(profile, { recursive: true, force: true })
  },
})

const problems = (page: Page): string[] => {
  const seen: string[] = []
  page.on('console', (message) => message.type() === 'error' && seen.push(message.text()))
  page.on('pageerror', (error) => seen.push(error.message))
  return seen
}

const open = async (page: Page): Promise<string[]> => {
  const seen = problems(page)
  await page.goto('/vault/index.html')
  await page.waitForFunction(() => 'lab' in window)
  return seen
}

type Window = { lab: Lab }

const run = (page: Page, holdAt?: number, seed?: number): Promise<Outcome> =>
  page.evaluate(([at, from]) => (window as unknown as Window).lab.run(at, from), [holdAt, seed] as const)

const held = async (page: Page, holdAt: number): Promise<{ outcome: Promise<Outcome> }> => {
  const outcome = run(page, holdAt)
  outcome.catch(() => {})
  const early = outcome.then((ended) => {
    throw new Error(`the capture ended before it was held: ${JSON.stringify(ended)}`)
  })
  early.catch(() => {})
  await Promise.race([page.waitForFunction(() => (window as unknown as Window).lab.held, null, { polling: 100 }), early])
  return { outcome }
}

const release = (page: Page): Promise<void> => page.evaluate(() => (window as unknown as Window).lab.release())

const done = (outcome: Outcome): Extract<Outcome, { ok: true }> => {
  expect(outcome).toMatchObject({ ok: true })
  const sound = outcome as Extract<Outcome, { ok: true }>
  expect(sound.checked).toBe(sound.sha256)
  return sound
}

const undisturbed = async (page: Page): Promise<string> => {
  const { sha256, gets } = done(await run(page))
  expect(gets).toBe(PIECES)
  await page.evaluate(() => (window as unknown as Window).lab.remove())
  return sha256
}

test('the build of the test page passes the same check as the page itself', () => {
  expect(checkDist(fileURLToPath(new URL('../dist-test/hosted/vault', import.meta.url)), 'hosted')).toEqual([])
})

test('the real worker writes one file under the strict policy, and the saved file is equal to it', async ({ page }) => {
  const seen = await open(page)
  const policy = await page.locator('meta[http-equiv="Content-Security-Policy"]').getAttribute('content')
  expect(policy).toContain("require-trusted-types-for 'script'")
  expect(policy).toContain("script-src 'self'")
  expect(await page.evaluate(() => {
    try {
      new Worker('x.js')
      return 'started'
    } catch (error) {
      return (error as Error).name
    }
  })).toBe('TypeError')
  await page.evaluate(() => ((window as unknown as Window).lab.violations.length = 0))
  seen.length = 0

  const outcome = done(await run(page))
  const download = page.waitForEvent('download')
  await page.evaluate(() => (window as unknown as Window).lab.save())
  const saved = readFileSync(await (await download).path())
  expect(saved.length).toBe(outcome.size)
  expect(createHash('sha256').update(saved).digest('hex')).toBe(outcome.sha256)
  expect(await page.evaluate(() => (window as unknown as Window).lab.violations)).toEqual([])
  expect(seen).toEqual([])
})

test('a page that is reloaded in the middle goes on and ends with the same file', async ({ page }) => {
  await open(page)
  const wanted = await undisturbed(page)
  await held(page, 9)
  await page.reload()
  await page.waitForFunction(() => 'lab' in window)
  const outcome = done(await run(page))
  expect(outcome.sha256).toBe(wanted)
  expect(outcome.gets).toBe(PIECES - 4)
})

test('a finished file stays the same after a reload, with the access files that are in it', async ({ page }) => {
  await open(page)
  const first = done(await run(page, undefined, 3))
  expect(first.former).toBe(false)
  await page.reload()
  await page.waitForFunction(() => 'lab' in window)
  const next = done(await run(page))
  expect(next.former).toBe(true)
  expect(next.gets).toBe(0)
  expect(next.sha256).toBe(first.sha256)
})

base('storage that is deleted in the middle stops the capture, and after a restart of the browser the next one is whole', async ({ baseURL }, testInfo) => {
  const profile = testInfo.outputPath('profile')
  const launch = async (): Promise<[BrowserContext, Page]> => {
    const context = await chromium.launchPersistentContext(profile, { baseURL })
    const page = await context.newPage()
    await open(page)
    return [context, page]
  }
  const [context, page] = await launch()
  const wanted = await undisturbed(page)
  const { outcome } = await held(page, 9)
  const devtools = await context.newCDPSession(page)
  await devtools.send('Storage.clearDataForOrigin', { origin: new URL(baseURL as string).origin, storageTypes: 'file_systems' })
  await release(page)
  expect(await outcome).toMatchObject({ ok: false, code: 'E_DISK', message: expect.stringMatching(/was deleted/) })
  expect(await run(page)).toMatchObject({ ok: false, code: 'E_DISK', message: expect.stringMatching(/close the browser/) })
  await context.close()
  const [restarted, again] = await launch()
  const next = done(await run(again))
  expect(next.sha256).toBe(wanted)
  expect(next.gets).toBe(PIECES)
  await restarted.close()
  rmSync(profile, { recursive: true, force: true })
})

test('a second tab cannot write while the first one holds the file', async ({ page, context }) => {
  await open(page)
  const { outcome } = await held(page, 9)
  const other = await context.newPage()
  await open(other)
  expect(await run(other)).toMatchObject({ ok: false, code: 'E_DISK', message: expect.stringMatching(/another window or tab/) })
  await release(page)
  const first = done(await outcome)
  expect(first.gets).toBe(PIECES)
})

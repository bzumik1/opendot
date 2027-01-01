import { expect, test as base, type BrowserContext, type Page } from '@playwright/test'
import { createHash } from 'node:crypto'
import { copyFileSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { build } from 'vite'
import { checkDist } from '../scripts/check-lib'
import { makeConfig } from '../scripts/config'
import type { Lab as Gate, Point } from './gate/page'
import { absent, family, forgettingServer, KINDS, launch, limitFirefoxStorage, processes, removeFirefoxHome, startedBrowser, type ForgettingServer, type Kind } from './vault/browsers'
import type { Lab, Outcome } from './vault/page'

const PIECES = 9

const test = base.extend<{ kind: Kind }>({
  kind: ['chromium', { option: true }],
  context: async ({ kind }, use, testInfo) => {
    const profile = testInfo.outputPath('profile')
    const context = await launch(kind, profile, testInfo.project.use.baseURL)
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

const local = (path: string): string => fileURLToPath(new URL(path, import.meta.url))

test.beforeAll(async () => {
  await build(makeConfig({ target: 'hosted', root: local('gate'), outDir: local('../dist-test/hosted/gate'), plan: local('../node_modules/.testkit/vault-plan.json') }))
})

test.afterAll(removeFirefoxHome)

for (const kind of KINDS) {
  const missing = absent(kind)

  test.describe(missing ? `${kind}, not run: ${missing}` : kind, () => {
    test.skip(missing !== null, missing ?? '')
    test.use({ kind })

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

    test(`storage that is deleted over CDP in the middle stops the capture, and after a restart of the browser the next one is whole${kind === 'chromium' ? '' : ' (not run: only Chromium has CDP, the gate cases delete the storage in both)'}`, async ({ baseURL }, testInfo) => {
      test.skip(kind !== 'chromium', 'only Chromium has CDP')
      const profile = testInfo.outputPath('cdp-profile')
      const restart = async (): Promise<[BrowserContext, Page]> => {
        const context = await launch(kind, profile, baseURL)
        const page = await context.newPage()
        await open(page)
        return [context, page]
      }
      const [context, page] = await restart()
      const wanted = await undisturbed(page)
      const { outcome } = await held(page, 9)
      const devtools = await context.newCDPSession(page)
      await devtools.send('Storage.clearDataForOrigin', { origin: new URL(baseURL as string).origin, storageTypes: 'file_systems' })
      await release(page)
      expect(await outcome).toMatchObject({ ok: false, code: 'E_DISK', message: expect.stringMatching(/was deleted/) })
      expect(await run(page)).toMatchObject({ ok: false, code: 'E_DISK', message: expect.stringMatching(/close the browser/) })
      await context.close()
      const [restarted, again] = await restart()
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

    test.describe('the gate', () => {
      type Step = 'open' | 'prepare' | 'save' | 'choose' | 'attach' | 'write' | 'read'

      const at = async (page: Page): Promise<string[]> => {
        const seen = problems(page)
        await page.goto('/gate/index.html')
        await page.waitForFunction(() => 'lab' in window)
        return seen
      }

      const step = (page: Page, name: Step) => page.evaluate((key) => (window as unknown as { lab: Gate }).lab[key](), name)

      const flashed = (page: Page): Promise<string[]> => page.evaluate(() => (window as unknown as { lab: Gate }).lab.flashed())

      const phase = (page: Page): Promise<string> => page.evaluate(() => (window as unknown as { lab: Gate }).lab.phase())

      const passed = async (page: Page, ...names: Step[]): Promise<void> => {
        for (const name of names) expect(await step(page, name), name).toEqual({ ok: true })
      }

      const reloaded = async (page: Page): Promise<void> => {
        await page.reload()
        await page.waitForFunction(() => 'lab' in window)
        await passed(page, 'open')
      }

      const saving = async (page: Page, path: string): Promise<Buffer> => {
        const download = page.waitForEvent('download')
        await passed(page, 'prepare')
        expect((await download).suggestedFilename()).toMatch(/^opendot-zaloha-\d{4}-\d{2}-\d{2}\.tar$/)
        await (await download).saveAs(path)
        return readFileSync(path)
      }

      const chosen = async (page: Page, file: string | Buffer) => {
        await page.locator('#chosen').setInputFiles(typeof file === 'string' ? file : { name: 'other.tar', mimeType: 'application/x-tar', buffer: file })
        return step(page, 'choose')
      }

      const WRONG = { ok: false, code: 'E_FILE', message: expect.stringMatching(/not the saved backup/) }
      const GONE = { ok: false, code: 'E_FILE', message: expect.stringMatching(/could not be read/) }
      const NEVER = { ok: false, code: 'E_SESSION', message: expect.stringMatching(/was not passed in this session/) }
      const OUTDATED = { ok: false, code: 'E_SESSION', message: expect.stringMatching(/not valid any more/) }
      const FULL = { ok: false, code: 'E_DISK', message: expect.stringMatching(/storage of the browser is full/) }
      const DELETED = { ok: false, code: 'E_DISK', message: expect.stringMatching(/storage of the browser was deleted/) }
      const LOST = { ok: false, code: 'E_DISK', message: expect.stringMatching(/working copy of the backup is gone or changed/) }
      const ATTACH = expect.stringMatching(/^attach [0-9a-f]{64}$/)

      const gets = (page: Page): Promise<number> => page.evaluate(() => (window as unknown as { lab: Gate }).lab.gets())

      const pieces = (page: Page): Promise<number> => page.evaluate(() => (window as unknown as { lab: Gate }).lab.pieces())

      const hashed = (data: Buffer): string => createHash('sha256').update(data).digest('hex')

      const holding = async (page: Page, point: Point, count = 1): Promise<{ outcome: ReturnType<typeof step> }> => {
        await page.evaluate(([at, after]) => (window as unknown as { lab: Gate }).lab.hold(at, after), [point, count] as const)
        const outcome = step(page, 'prepare')
        outcome.catch(() => {})
        const early = outcome.then((ended) => {
          throw new Error(`the step ended before it was held: ${JSON.stringify(ended)}`)
        })
        early.catch(() => {})
        await Promise.race([page.waitForFunction(() => (window as unknown as { lab: Gate }).lab.held, null, { polling: 100 }), early])
        return { outcome }
      }

      const resume = (page: Page): Promise<void> => page.evaluate(() => (window as unknown as { lab: Gate }).lab.release())

      const baseline = async (baseURL: string | undefined, profile: string, path: string): Promise<string> => {
        const context = await launch(kind, profile, baseURL)
        const page = await context.newPage()
        await at(page)
        await passed(page, 'open')
        const saved = await saving(page, path)
        await context.close()
        rmSync(profile, { recursive: true, force: true })
        return hashed(saved)
      }

      const finished = async (page: Page, path: string, wanted: string): Promise<void> => {
        expect(hashed(await saving(page, path))).toBe(wanted)
        expect(await flashed(page)).toEqual([])
        expect(await chosen(page, path)).toEqual({ ok: true })
        await passed(page, 'attach')
        expect(await flashed(page)).toEqual([ATTACH])
      }

      const HELD_NAND = 15

      test('full storage in the middle of the reading stops it, and with room again the reading goes on to the same file', async ({ baseURL }, testInfo) => {
        const wanted = await baseline(baseURL, testInfo.outputPath('baseline'), testInfo.outputPath('wanted.tar'))
        const profile = testInfo.outputPath('full')
        if (kind === 'firefox') limitFirefoxStorage(profile, 4096)
        const context = await launch(kind, profile, baseURL)
        let page = await context.newPage()
        await at(page)
        await passed(page, 'open')
        const total = await pieces(page)
        let restarted: BrowserContext | null = null
        if (kind === 'chromium') {
          const devtools = await context.newCDPSession(page)
          const origin = new URL(baseURL as string).origin
          const { outcome } = await holding(page, 'reading', HELD_NAND)
          await devtools.send('Storage.overrideQuotaForOrigin', { origin, quotaSize: 4194304 })
          await resume(page)
          expect(await outcome).toEqual(FULL)
          const before = await gets(page)
          expect(before).toBeGreaterThan(0)
          expect(before).toBeLessThan(total)
          expect(await step(page, 'read')).toEqual(FULL)
          expect(await step(page, 'attach')).toEqual(NEVER)
          expect(await flashed(page)).toEqual([])
          await devtools.send('Storage.overrideQuotaForOrigin', { origin })
          const stopped = await gets(page)
          await passed(page, 'read')
          expect((await gets(page)) - stopped).toBeLessThan(total)
          await finished(page, testInfo.outputPath('saved.tar'), wanted)
        } else {
          expect(await step(page, 'read')).toEqual(FULL)
          const before = await gets(page)
          expect(before).toBeGreaterThan(0)
          expect(before).toBeLessThan(total)
          expect(await step(page, 'read')).toEqual(FULL)
          expect(await step(page, 'attach')).toEqual(NEVER)
          expect(await flashed(page)).toEqual([])
          await context.close()
          limitFirefoxStorage(profile, -1)
          restarted = await launch(kind, profile, baseURL)
          page = await restarted.newPage()
          await at(page)
          await passed(page, 'open', 'read')
          expect(await gets(page)).toBeGreaterThan(0)
          expect(await gets(page)).toBeLessThan(total)
          await finished(page, testInfo.outputPath('saved.tar'), wanted)
        }
        await (restarted ?? context).close()
        rmSync(profile, { recursive: true, force: true })
      })

      test('a cancelled download gives no permission, and the file saved again goes on', async ({ page }, testInfo) => {
        const seen = await at(page)
        await passed(page, 'open')
        const cancelled = page.waitForEvent('download')
        await passed(page, 'prepare')
        await (await cancelled).cancel()
        expect(await (await cancelled).failure()).toBe('canceled')
        expect(await step(page, 'attach')).toEqual(NEVER)
        expect(await step(page, 'write')).toMatchObject({ ok: false, code: 'E_SESSION' })
        expect(await flashed(page)).toEqual([])
        const path = testInfo.outputPath('saved.tar')
        const download = page.waitForEvent('download')
        await passed(page, 'save')
        await (await download).saveAs(path)
        expect(await chosen(page, path)).toEqual({ ok: true })
        await passed(page, 'attach')
        expect(await flashed(page)).toEqual([ATTACH])
        expect(seen).toEqual([])
      })

      test('a download that was cut gives no permission, and the file saved again goes on', async ({ page }, testInfo) => {
        const seen = await at(page)
        await passed(page, 'open')
        const whole = await saving(page, testInfo.outputPath('whole.tar'))
        const cut = testInfo.outputPath('cut.tar')
        for (const length of [0, 512, whole.length >> 1, whole.length - 1024]) {
          writeFileSync(cut, whole.subarray(0, length))
          expect(await chosen(page, cut), `${length} bytes`).toEqual(WRONG)
          expect(await step(page, 'attach')).toEqual(NEVER)
        }
        expect(await flashed(page)).toEqual([])
        const path = testInfo.outputPath('saved.tar')
        const download = page.waitForEvent('download')
        await passed(page, 'save')
        await (await download).saveAs(path)
        expect(await chosen(page, path)).toEqual({ ok: true })
        await passed(page, 'attach')
        expect(await flashed(page)).toEqual([ATTACH])
        expect(seen).toEqual([])
      })

      const STEPS = [
        { name: 'in the middle of the reading', point: 'reading' as const, count: HELD_NAND },
        { name: 'in the middle of the sealing', point: 'sealing' as const, count: 1 },
        { name: 'in the middle of the check', point: 'checking' as const, count: 1 },
        { name: 'after the save', point: null, count: 0 },
        { name: 'after the choice', point: null, count: 0 },
      ]

      for (const { name, point, count } of STEPS) {
        test(`a tab closed ${name} leaves no permission, and a new one ends with the same file`, async ({ page, context, baseURL }, testInfo) => {
          const wanted = await baseline(baseURL, testInfo.outputPath('baseline'), testInfo.outputPath('wanted.tar'))
          await at(page)
          await passed(page, 'open')
          const old = testInfo.outputPath('old.tar')
          if (point) {
            await holding(page, point, count)
          } else {
            await saving(page, old)
            if (name === 'after the choice') expect(await chosen(page, old)).toEqual({ ok: true })
          }
          expect(await flashed(page)).toEqual([])
          await page.close()
          const other = await context.newPage()
          const seen = await at(other)
          await passed(other, 'open')
          expect(await phase(other)).toBe('nothing')
          expect(await step(other, 'attach')).toEqual(NEVER)
          expect(await step(other, 'write')).toMatchObject({ ok: false, code: 'E_SESSION' })
          if (!point) expect(await chosen(other, old)).toEqual(NEVER)
          expect(await flashed(other)).toEqual([])
          const path = testInfo.outputPath('saved.tar')
          expect(hashed(await saving(other, path))).toBe(wanted)
          if (point === 'reading') {
            expect(await gets(other)).toBeGreaterThan(0)
            expect(await gets(other)).toBeLessThan(await pieces(other))
          } else {
            expect(await gets(other)).toBe(0)
          }
          expect(await step(other, 'attach')).toEqual(NEVER)
          expect(await flashed(other)).toEqual([])
          expect(await chosen(other, point ? path : old)).toEqual({ ok: true })
          await passed(other, 'attach')
          expect(await flashed(other)).toEqual([ATTACH])
          expect(seen).toEqual([])
        })
      }

      test.describe('storage that the browser deletes', () => {
        let server: ForgettingServer

        test.beforeAll(async () => {
          server = await forgettingServer()
        })

        test.afterAll(async () => {
          await server.close()
        })

        const forget = async (context: BrowserContext): Promise<void> => {
          const other = await context.newPage()
          expect((await other.goto(`${server.url}/forget`))?.status()).toBe(200)
          await other.close()
        }

        const stored = (page: Page): Promise<string[]> =>
          page.evaluate(async () => {
            const names: string[] = []
            for await (const name of (await navigator.storage.getDirectory()).keys()) names.push(name)
            return names.sort()
          })

        const there = async (page: Page): Promise<void> => {
          await page.goto(`${server.url}/gate/index.html`)
          await page.waitForFunction(() => 'lab' in window)
          await passed(page, 'open')
        }

        test('in the middle of the reading stops it, and the next one is whole', async ({ page, context, baseURL }, testInfo) => {
          const wanted = await baseline(baseURL, testInfo.outputPath('baseline'), testInfo.outputPath('wanted.tar'))
          await there(page)
          const { outcome } = await holding(page, 'reading', HELD_NAND)
          expect(await stored(page)).toContain('backup.tar')
          await forget(context)
          expect(await stored(page)).toEqual([])
          await resume(page)
          expect(await outcome).toEqual(DELETED)
          expect(await step(page, 'attach')).toEqual(NEVER)
          expect(await flashed(page)).toEqual([])
          const stopped = await gets(page)
          await passed(page, 'read')
          expect((await gets(page)) - stopped).toBe(await pieces(page))
          await finished(page, testInfo.outputPath('saved.tar'), wanted)
        })

        test('after the file was chosen stops the attach, and the next reading is whole', async ({ page, context }, testInfo) => {
          await there(page)
          const path = testInfo.outputPath('saved.tar')
          const wanted = hashed(await saving(page, path))
          expect(await chosen(page, path)).toEqual({ ok: true })
          await forget(context)
          expect(await stored(page)).toEqual([])
          expect(await step(page, 'attach')).toEqual(LOST)
          expect(await step(page, 'attach')).toEqual(OUTDATED)
          expect(await flashed(page)).toEqual([])
          const stopped = await gets(page)
          await passed(page, 'read')
          expect((await gets(page)) - stopped).toBe(await pieces(page))
          await finished(page, testInfo.outputPath('next.tar'), wanted)
        })
      })

      test('a browser killed in the middle of the reading starts again with the same profile and ends with the same file', async ({ baseURL }, testInfo) => {
        const wanted = await baseline(baseURL, testInfo.outputPath('baseline'), testInfo.outputPath('wanted.tar'))
        const profile = testInfo.outputPath('killed')
        const context = await launch(kind, profile, baseURL)
        const page = await context.newPage()
        await at(page)
        await passed(page, 'open')
        await holding(page, 'reading', HELD_NAND)
        expect(await flashed(page)).toEqual([])
        const pid = startedBrowser(profile)
        const mine = family(pid).map((one) => one.pid)
        const closed = new Promise<void>((resolve) => context.once('close', () => resolve()))
        process.kill(pid, 'SIGKILL')
        await closed
        await expect.poll(() => processes().filter((one) => mine.includes(one.pid)).length, { timeout: 60000 }).toBe(0)
        const restarted = await launch(kind, profile, baseURL)
        const again = await restarted.newPage()
        const seen = await at(again)
        await passed(again, 'open')
        expect(await phase(again)).toBe('nothing')
        expect(await step(again, 'attach')).toEqual(NEVER)
        expect(await flashed(again)).toEqual([])
        const path = testInfo.outputPath('saved.tar')
        expect(hashed(await saving(again, path))).toBe(wanted)
        expect(await gets(again)).toBeGreaterThan(0)
        expect(await gets(again)).toBeLessThan(await pieces(again))
        expect(await chosen(again, path)).toEqual({ ok: true })
        await passed(again, 'attach')
        expect(await flashed(again)).toEqual([ATTACH])
        expect(seen).toEqual([])
        await restarted.close()
        rmSync(profile, { recursive: true, force: true })
      })

      test('takes the saved file chosen again, and no other one', async ({ page }, testInfo) => {
        const seen = await at(page)
        await passed(page, 'open')
        const path = testInfo.outputPath('saved.tar')
        const saved = await saving(page, path)
        const flipped = Buffer.from(saved)
        flipped[flipped.length >> 1]! ^= 1
        expect(await chosen(page, flipped)).toEqual(WRONG)
        expect(await chosen(page, saved.subarray(0, saved.length - 1))).toEqual(WRONG)
        const copy = testInfo.outputPath('copy.tar')
        copyFileSync(path, copy)
        await page.locator('#chosen').setInputFiles(copy)
        rmSync(copy)
        expect(await step(page, 'choose')).toEqual({ ok: false, code: 'E_FILE', message: expect.stringMatching(/not the saved backup|could not be read/) })
        copyFileSync(path, copy)
        await page.locator('#chosen').setInputFiles(copy)
        await page.waitForTimeout(1100)
        writeFileSync(copy, flipped)
        expect(await step(page, 'choose')).toEqual(kind === 'chromium' ? GONE : WRONG)
        expect(await flashed(page)).toEqual([])
        expect(await chosen(page, path)).toEqual({ ok: true })
        await passed(page, 'attach')
        expect(await flashed(page)).toEqual([expect.stringMatching(/^attach [0-9a-f]{64}$/)])
        expect(seen).toEqual([])
      })

      test('keeps in the private storage how far the writing came, which only takes rights away', async ({ page }, testInfo) => {
        await at(page)
        await passed(page, 'open')
        const path = testInfo.outputPath('saved.tar')
        await saving(page, path)
        expect(await chosen(page, path)).toEqual({ ok: true })
        await passed(page, 'attach')
        expect(await phase(page)).toBe('attached')
        await reloaded(page)
        expect(await phase(page)).toBe('attached')
        await passed(page, 'prepare')
        expect(await chosen(page, path)).toEqual({ ok: true })
        await passed(page, 'attach', 'write')
        await reloaded(page)
        expect(await phase(page)).toBe('writing')
        expect(await step(page, 'read')).toEqual({ ok: false, code: 'E_STATE', message: expect.stringMatching(/only the way back/) })
        expect(await flashed(page)).toEqual([])
      })

      test('lets one tab work, and another one after the first was closed', async ({ page, context }) => {
        await at(page)
        await passed(page, 'open')
        const other = await context.newPage()
        await at(other)
        expect(await step(other, 'open')).toEqual({ ok: false, code: 'E_TAB', message: expect.stringMatching(/another tab/) })
        await page.close()
        await expect.poll(() => other.evaluate(async () => (await navigator.locks.query()).held?.length), { timeout: 5000 }).toBe(0)
        await passed(other, 'open', 'read')
      })

      test('gives nothing more to a tab whose lock was taken away', async ({ page }, testInfo) => {
        await at(page)
        await passed(page, 'open')
        const path = testInfo.outputPath('saved.tar')
        await saving(page, path)
        await page.evaluate(() => new Promise<void>((granted) => {
          void navigator.locks.request('opendot-web-flasher', { steal: true }, () => {
            granted()
            return new Promise<void>(() => {})
          })
        }))
        expect(await chosen(page, path)).toMatchObject({ ok: false, code: 'E_TAB' })
        expect(await step(page, 'read')).toMatchObject({ ok: false, code: 'E_TAB' })
        expect(await flashed(page)).toEqual([])
      })
    })
  })
}

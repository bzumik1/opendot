import { expect, test as base, type Page } from '@playwright/test'
import { spawn } from 'node:child_process'
import { existsSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import { walk } from './flow'
import { cspViolations, expert, newRig, watch, type Rig } from './harness'

const here = fileURLToPath(new URL('..', import.meta.url))
const program = process.env.OPENDOT_SIMULATED_ECHO ?? join(here, '../tools/opendot-flasher/target/debug/examples/simulated_echo')

interface Companion {
  rig: Rig
  session: string
  second: string
  start(): Promise<string>
  link(): Promise<string>
  stop(): Promise<void>
}

const test = base.extend<{ companion: Companion }>({
  companion: async ({}, use) => {
    if (!existsSync(program)) throw new Error(`Build the simulated Echo first: ${program}`)
    const rig = newRig()
    const session = join(rig.scratch, 'session')
    const second = join(rig.scratch, 'second')
    let child: ReturnType<typeof run> | null = null
    const run = () => {
      const process = spawn(program, [rig.bench.base, join(here, 'dist-test/companion'), session, second], {
        stdio: ['pipe', 'pipe', 'inherit'],
      })
      return { process, lines: createInterface({ input: process.stdout })[Symbol.asyncIterator]() }
    }
    const read = async (): Promise<string> => {
      const line = await child?.lines.next()
      if (!line || line.done) throw new Error('the companion ended')
      return line.value
    }
    const companion: Companion = {
      rig,
      session,
      second,
      start: () => {
        child = run()
        return read()
      },
      link: () => {
        child?.process.stdin.write('\n')
        return read()
      },
      stop: async () => {
        const running = child
        child = null
        if (!running || running.process.exitCode !== null) return
        const ended = new Promise((resolve) => running.process.once('exit', resolve))
        running.process.stdin.end()
        await ended
      },
    }
    await use(companion)
    await companion.stop()
    rig.bench.dispose()
  },
})

const visit = async (page: Page, link: string): Promise<void> => {
  await page.goto('about:blank')
  await page.goto(link)
  await expert(page)
  await expect(page.locator('#stage-title')).toBeVisible()
  await expect(page.locator('.stages')).toBeVisible()
}

const SELECT_REPORT = 'style-src-attr inline SELECT'
const SELECT_MESSAGE = /^Refused to apply a stylesheet because its hash, its nonce, or 'unsafe-inline' appears in neither/

const clean = async (page: Page, companion: Companion, origin: string): Promise<void> => {
  const webkit = page.context().browser()?.browserType().name() === 'webkit'
  const reports = await cspViolations(page)
  const selects = webkit ? reports.filter((line) => line === SELECT_REPORT).length : 0
  const messages = companion.rig.consoleErrors.filter((line) => SELECT_MESSAGE.test(line)).length
  expect(companion.rig.requests.filter((url) => !url.startsWith(origin))).toEqual([])
  expect(reports.filter((line) => !(webkit && line === SELECT_REPORT))).toEqual([])
  expect(messages).toBe(selects)
  expect(companion.rig.consoleErrors.filter((line) => !SELECT_MESSAGE.test(line))).toEqual([])
}

test('the whole installation runs, over a restart of the program', async ({ page, companion }) => {
  watch(page, companion.rig)
  const first = await companion.start()
  await visit(page, first)
  expect(page.url()).not.toContain('code=')
  expect(new URL(page.url()).hostname).toBe('127.0.0.1')
  await walk(page, companion.rig, { until: (heading) => heading === 'Cold start into slot B' })
  await clean(page, companion, new URL(first).origin)
  await page.goto('about:blank')
  await companion.stop()

  companion.rig.requests.length = 0
  companion.rig.consoleErrors.length = 0
  const again = await companion.start()
  await visit(page, again)
  await walk(page, companion.rig, { until: (heading) => heading === 'Wi-Fi and Home Assistant' })
  await expect(page.getByText('VERIFIED').first()).toBeVisible()

  await page.getByLabel('Wi-Fi name').fill('testnet')
  await page.getByLabel('Wi-Fi password').fill('a password for a test')
  await page.getByRole('button', { name: 'Send the Wi-Fi details' }).click()
  await expect(page.getByText('Connected to OpenDot test.')).toBeVisible()
  await expect(page.getByText('The Echo joined the Wi-Fi.')).toBeVisible()
  await page.getByRole('button', { name: 'Show the encryption key' }).click()
  await expect(page.locator('pre.secret')).toHaveText(/^\s*[A-Za-z0-9+/]{43}=\s*$/)
  const key = (await page.locator('pre.secret').innerText()).trim()
  expect(readFileSync(join(companion.session, 'session.json'), 'utf8')).not.toContain(key)
  expect(statSync(join(companion.session, 'keys')).mode & 0o777).toBe(0o700)
  expect(existsSync(join(companion.second, 'session.json'))).toBe(true)
  await clean(page, companion, new URL(again).origin)
})

test('the way back runs, and a link works once', async ({ page, browser, companion }) => {
  watch(page, companion.rig)
  const link = await companion.start()
  await visit(page, link)
  await walk(page, companion.rig, { until: (heading) => heading === 'Cold start into slot A' })
  const fresh = await browser.newContext()
  const other = await fresh.newPage()
  await other.goto(link)
  await expect(other.locator('.technical pre')).toContainText('E_CODE')
  await other.close()
  await page.getByRole('button', { name: /Open the way back/ }).click()
  await walk(page, companion.rig, { until: (heading) => heading === 'The old software runs again' })
  for (const name of ['uboot_a', 'uboot_b', 'boot_a', 'boot_b', 'system_a', 'system_b']) {
    expect(companion.rig.bench.volume(name).equals(companion.rig.bench.original(name)), name).toBe(true)
    expect(companion.rig.bench.torn(name)).toBe(false)
  }

  const next = await fresh.newPage()
  watch(next, companion.rig)
  await visit(next, await companion.link())
  await expect(page.locator('body')).toContainText(/another|other page/i)
  expect(await cspViolations(next)).toEqual([])
  await fresh.close()
})

test('a stamped pair is installed over a restart of the program', async ({ page, companion, browserName }) => {
  test.skip(browserName !== 'chromium', 'the page is the same in every browser')
  watch(page, companion.rig)
  companion.rig.bench.pair = true
  await visit(page, await companion.start())
  await walk(page, companion.rig, { until: (heading) => heading === 'Write U-Boot, both copies' })
  await page.goto('about:blank')
  await companion.stop()
  await visit(page, await companion.start())
  await walk(page, companion.rig, { until: (heading) => heading === 'Wi-Fi and Home Assistant' })
  await expect(page.getByText('VERIFIED PAIR').first()).toBeVisible()
  for (const [index, name] of ['uboot_a', 'uboot_b'].entries()) {
    const image = readFileSync(companion.rig.bench.uboots()[index]!.path)
    expect(companion.rig.bench.volume(name).subarray(0, image.length).equals(image), name).toBe(true)
  }
})

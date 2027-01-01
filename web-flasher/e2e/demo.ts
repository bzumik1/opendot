import { expect, test as base, type Page } from '@playwright/test'
import { spawn, type ChildProcess } from 'node:child_process'
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import { contrast, structure } from './checks'
import { cspViolations, expert, shoot, watch, type Rig } from './harness'

const program = process.env.OPENDOT_FLASHER ?? fileURLToPath(new URL('../../tools/opendot-flasher/target/debug/opendot-flasher', import.meta.url))

type Look = (name: string) => Promise<void>

interface Demo {
  page: Page
  look: Look
  errors: string[]
  child: ChildProcess
  scratch: string
}

base.describe.configure({ mode: 'parallel' })

const test = base.extend<{ demo: Demo }>({
  demo: async ({ page, browserName }, use) => {
    if (!existsSync(program)) throw new Error(`Build the program first: ${program}`)
    const scratch = mkdtempSync(join(tmpdir(), 'opendot-demo-e2e-'))
    const child = spawn(program, ['--demo', '--no-open'], {
      stdio: ['pipe', 'pipe', 'inherit'],
      env: { ...process.env, TMPDIR: scratch },
    })
    const lines = createInterface({ input: child.stdout })
    const link = await new Promise<string>((done, failed) => {
      lines.on('line', (line) => /^http:\/\/127\.0\.0\.1:[0-9]+\/#code=/.test(line) && done(line))
      child.once('exit', () => failed(new Error('the demo ended')))
    })
    const errors: string[] = []
    const rig = { requests: [], consoleErrors: errors } as unknown as Rig
    watch(page, rig)
    await page.goto(link)
    await expert(page)
    await expect(page.locator('#stage-title')).toHaveText('Confirm that everything is ready')
    const overflow: string[] = []
    const seen = new Set<string>()
    const look: Look = async (name) => {
      if (browserName !== 'chromium' || seen.has(name)) return
      seen.add(name)
      expect((await structure(page)).map((line) => `${name}: ${line}`)).toEqual([])
      await shoot(page, `demo-${String(seen.size).padStart(2, '0')}-${name}`, overflow)
    }
    await use({ page, look, errors, child, scratch })
    expect(overflow).toEqual([])
    expect(await contrast(page)).toEqual([])
    if (browserName !== 'webkit') {
      expect(await cspViolations(page)).toEqual([])
      expect(errors).toEqual([])
    }
    expect(rig.requests.filter((url) => !url.startsWith(new URL(link).origin))).toEqual([])
    if (child.exitCode === null) {
      const ended = new Promise((done) => child.once('exit', done))
      child.kill('SIGINT')
      await ended
    }
    expect(readdirSync(scratch)).toEqual([])
    rmSync(scratch, { recursive: true })
  },
})

const title = async (page: Page): Promise<string> => (await page.locator('#stage-title').innerText()).trim()
const press = (page: Page, name: string): Promise<void> => page.getByRole('button', { name, exact: true }).click()
const has = async (page: Page, name: string): Promise<boolean> => (await page.getByRole('button', { name, exact: true }).count()) > 0
const idle = (page: Page): Promise<void> => expect(page.locator('.content[aria-busy="false"]')).toBeVisible()

const tick = async (page: Page): Promise<void> => {
  for (const box of await page.locator('main').getByRole('checkbox').all()) if (!(await box.isChecked())) await box.check()
}

const shown = async (page: Page, name: string): Promise<boolean> => (await has(page, name)) && (await page.getByRole('button', { name, exact: true }).isVisible())

const connect = async (page: Page): Promise<boolean> => {
  for (const name of ['Use the sample files of the demo', 'Connect to the running flasher', 'Load the flasher', 'Connect to the flasher', 'Connect to U-Boot']) {
    if (!(await shown(page, name))) continue
    await press(page, name)
    return true
  }
  return false
}

const click = async (page: Page): Promise<void> => {
  const heading = await title(page)
  if (heading === 'Confirm that everything is ready') {
    await tick(page)
    await press(page, 'Continue')
  } else if (await has(page, 'Let the simulated Echo answer')) {
    await press(page, 'Let the simulated Echo answer')
    await expect(page.getByLabel('Answer from the Echo')).toHaveValue(/^OPENDOT-REPORT/)
    await tick(page)
    await press(page, 'Check the answer')
  } else if (heading === 'Choose the release') {
    await press(page, 'Use the sample files of the demo')
    await expect(page.getByText('2 whole builds')).toBeVisible()
    await press(page, 'Copy them into the fields')
    await expect(page.getByText('This is the file you chose.')).toHaveCount(2)
    await tick(page)
    await press(page, 'Check the release')
  } else if (heading === 'Keys for this Echo') {
    if (await has(page, 'Use this way')) await press(page, 'Use this way')
    else {
      await press(page, 'Use the sample files of the demo')
      await expect(page.getByText('approver.pub: present')).toBeVisible()
      await press(page, 'Copy it into the field')
      await press(page, 'Check and save the keys')
    }
  } else if (await has(page, 'Start the backup')) await press(page, 'Start the backup')
  else if (await has(page, 'Check the backup and prepare the way back')) await press(page, 'Check the backup and prepare the way back')
  else if (await has(page, 'Make and check the second copy')) await press(page, 'Make and check the second copy')
  else if (await has(page, 'Start going back')) {
    await page.getByLabel('Type GO BACK to start').fill('GO BACK')
    await press(page, 'Start going back')
  } else if (await has(page, 'Bring the old software back')) await press(page, 'Bring the old software back')
  else if (await has(page, 'Run the dry run')) await press(page, 'Run the dry run')
  else if (await has(page, 'Run this step')) {
    await tick(page)
    await press(page, 'Run this step')
  } else if (await has(page, 'Close the flash and restart')) await press(page, 'Close the flash and restart')
  else if (!(await connect(page))) throw new Error(`nothing to press at: ${heading}`)
}

const slug = (heading: string): string => heading.toLowerCase().replace(/[^a-z0-9]+/g, '-').slice(0, 40)

const go = async ({ page, look }: Demo, until: (heading: string) => boolean | Promise<boolean>): Promise<void> => {
  for (let count = 0; count < 120; count++) {
    await idle(page)
    const heading = await title(page)
    if (await until(heading)) return
    await look(slug(heading))
    const before = await page.locator('main').innerText()
    await click(page)
    await expect.poll(async () => (await page.locator('.content[aria-busy="false"]').count()) > 0 && (await page.locator('main').innerText()) !== before, { timeout: 60000 }).toBe(true)
  }
  throw new Error('the demo does not come to an end')
}

test('the whole installation can be clicked through', async ({ demo }) => {
  const { page, look } = demo
  await expect(page.getByText('Demo with a simulated Echo').first()).toBeVisible()
  await go(demo, (heading) => heading === 'Open the flash and compare it with the backup')
  await expect(page.getByRole('button', { name: 'Run this step', exact: true })).toBeDisabled()
  await look('first-write')
  await go(demo, (heading) => heading === 'Wi-Fi and Home Assistant')
  await page.getByLabel('Wi-Fi name').fill('home')
  await page.getByLabel('Wi-Fi password').fill('a password for a test')
  await press(page, 'Send the Wi-Fi details')
  await expect(page.getByText('The Echo joined the Wi-Fi.')).toBeVisible()
  await look('finish')
  await page.getByText('Log and session report').click()
  const saved = page.waitForEvent('download')
  await press(page, 'Save the session report')
  const file = await saved
  expect(file.suggestedFilename()).toMatch(/^opendot-session-report-.*\.txt$/)
  const report = readFileSync(await file.path(), 'utf8')
  expect(report).toContain('VERIFIED PAIR')
  expect(report).not.toMatch(/[0-9A-F]{2}(:[0-9A-F]{2}){5}|a password for a test|\/var\/|\/tmp\//i)
  await look('log')
})

test('the help and the way back work from the first write on', async ({ demo }) => {
  const { page, look } = demo
  await press(page, 'Help and recovery')
  await expect(page.getByText('Nothing has been written to the Echo in this session.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Go back to the old software', exact: true })).toHaveCount(0)
  await look('help-before')
  await press(page, 'Close the help')
  await go(demo, (heading) => heading === 'Cold start into slot A')
  await press(page, 'Help and recovery')
  await expect(page.getByText('The way back is ready.')).toBeVisible()
  await page.getByText('The Echo lost its power while the tool was writing').click()
  await look('help-ready')
  await press(page, 'Go back to the old software')
  await go(demo, (heading) => heading === 'The old software runs again')
  await look('went-back')
})

test('a power cut in the middle of the U-Boot pair is explained and repaired', async ({ demo }) => {
  const { page, look } = demo
  const both = 'Write U-Boot, both copies'
  await go(demo, (heading) => heading === both || heading === 'Fourth opening of the flash')
  await page.getByText('Try another situation').click()
  await go(demo, async (heading) => heading === both || (await page.locator('.error code').count()) > 0)
  await page.getByLabel('What goes wrong next').selectOption('cut')
  await go(demo, async () => (await page.locator('.error code').count()) > 0)
  await expect(page.locator('.error')).toContainText('U-Boot')
  await look('cut')
  await press(page, 'Help and recovery')
  await expect(page.getByText('it has begun and is not checked yet.', { exact: false }).first()).toBeVisible()
  await press(page, 'Close the help')
  await expect(page.getByRole('button', { name: 'Connect to the running flasher', exact: true })).toBeEnabled()
  await expect(page.getByRole('button', { name: 'Connect to U-Boot', exact: true })).toBeHidden()
  await page.getByText('The Echo lost its power or has restarted', { exact: true }).click()
  await expect(page.getByRole('button', { name: 'Connect to U-Boot', exact: true })).toBeDisabled()
  await look('cut-restarted')
  await page.getByLabel(/^I am sure: this Echo was without power/).check()
  await press(page, 'Connect to U-Boot')
  await go(demo, (heading) => heading === 'Wi-Fi and Home Assistant')
})

test('an Echo that starts copy B is sent to the way back', async ({ demo }) => {
  const { page, look } = demo
  await go(demo, async (heading) => heading.includes('new U-Boot') && (await has(page, 'Let the simulated Echo answer')))
  await page.getByText('Try another situation').click()
  await page.getByLabel('What goes wrong next').selectOption('copy-b')
  await idle(page)
  await click(page)
  await expect(page.locator('.error code')).toHaveText('E_COPY_B')
  await look('copy-b')
  await expect(page.locator('#stage-title')).toHaveText('The installation ends here')
  await expect(page.getByRole('button', { name: 'Let the simulated Echo answer', exact: true })).toHaveCount(0)
  await page.locator('main').getByRole('button', { name: 'Go back to the old software', exact: true }).click()
  await go(demo, (heading) => heading === 'The old software runs again')
})

test('a dropped folder clears the release before it is read, also when it cannot be read', async ({ demo }) => {
  const { page } = demo
  await go(demo, (heading) => heading === 'Choose the release')
  const ready = async (): Promise<void> => {
    await press(page, 'Use the sample files of the demo')
    await expect(page.getByText('2 whole builds')).toBeVisible()
    await press(page, 'Copy them into the fields')
    await expect(page.getByLabel('SHA-256 of the U-Boot file for copy A', { exact: true })).not.toHaveValue('')
    await expect(page.getByText('This is the file you chose.')).toHaveCount(2)
    await tick(page)
    await expect(page.getByRole('button', { name: 'Check the release', exact: true })).toBeEnabled()
  }
  const drop = (count: number): Promise<void> =>
    page.evaluate((wanted) => {
      const gate = window as unknown as { give: () => void }
      const file = { isFile: true, isDirectory: false, fullPath: '/x' }
      const readEntries = (done: (list: object[]) => void): void => {
        gate.give = () => done(Array.from({ length: wanted }, () => file))
      }
      const root = { isFile: false, isDirectory: true, fullPath: '/set', createReader: () => ({ readEntries }) }
      const event = new Event('drop', { bubbles: true, cancelable: true })
      Object.defineProperty(event, 'dataTransfer', { value: { items: [{ kind: 'file', webkitGetAsEntry: () => root }], files: [] } })
      document.querySelector('.drop')?.dispatchEvent(event)
    }, count)
  await ready()
  await drop(5001)
  await expect(page.getByLabel('SHA-256 of the U-Boot file for copy A', { exact: true })).toHaveValue('')
  await expect(page.getByRole('checkbox', { name: /not from this folder/ })).not.toBeChecked()
  await expect(page.getByLabel('Choose the release folder', { exact: true })).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Check the release', exact: true })).toBeDisabled()
  await page.evaluate(() => (window as unknown as { give: () => void }).give())
  await expect(page.locator('.error')).toContainText('more than 5000')
  await expect(page.getByLabel('Choose the release folder', { exact: true })).toBeEnabled()
  await expect(page.getByRole('button', { name: 'Check the release', exact: true })).toBeDisabled()
  await ready()
})

const hold = (page: Page): Promise<void> =>
  page.evaluate(() => {
    const { send } = WebSocket.prototype
    WebSocket.prototype.send = function (data) {
      WebSocket.prototype.send = send
      const read = this.onmessage
      const kept: MessageEvent[] = []
      this.onmessage = (event) => kept.push(event)
      Object.assign(window, {
        give: () => {
          this.onmessage = read
          for (const event of kept) read?.call(this, event)
        },
      })
      send.call(this, data)
    }
  })

const waits = async (page: Page, name: string, label: string): Promise<void> => {
  const copy = page.getByRole('button', { name, exact: true })
  const field = page.getByLabel(label, { exact: true })
  for (const load of ['first', 'again']) {
    await field.fill('')
    await hold(page)
    await press(page, 'Use the sample files of the demo')
    await expect(page.locator('.content[aria-busy="true"]')).toBeVisible()
    await expect(copy, load).toBeDisabled()
    await page.evaluate(() => (window as unknown as { give: () => void }).give())
    await copy.click()
    await expect(field, load).not.toHaveValue('')
  }
}

test('the values of the demo cannot be copied while its sample files are read', async ({ demo }) => {
  const { page } = demo
  await go(demo, (heading) => heading === 'Choose the release')
  await waits(page, 'Copy them into the fields', 'SHA-256 of the U-Boot file for copy A')
  await go(demo, async (heading) => heading === 'Keys for this Echo' && (await has(page, 'Copy it into the field')))
  await waits(page, 'Copy it into the field', 'Wi-Fi address of the Echo')
})

test('a second Ctrl-C ends the program at once while the Echo works', async ({ demo }) => {
  const { page, child, scratch } = demo
  await go(demo, async () => has(page, 'Start the backup'))
  await press(page, 'Start the backup')
  await expect(page.locator('.content[aria-busy="true"]')).toBeVisible()
  const ended = new Promise((done) => child.once('exit', done))
  const start = Date.now()
  child.kill('SIGINT')
  await new Promise((done) => setTimeout(done, 300))
  expect(child.exitCode).toBe(null)
  child.kill('SIGINT')
  expect(await ended).toBe(130)
  expect(Date.now() - start).toBeLessThan(2000)
  expect(readdirSync(scratch)).toEqual([])
})

test('a page that is loaded again without its link says how to go on', async ({ demo }) => {
  const { page, look } = demo
  await page.reload()
  await expert(page)
  await expect(page.locator('#stage-title')).toHaveText('This page has no connection to the program any more')
  await expect(page.getByText('press Enter and open the new link', { exact: false })).toBeVisible()
  await expect(page.locator('main').getByRole('button')).toHaveCount(0)
  await look('reloaded')
})

test('an Echo with the stamped U-Boot, or one that begins with copy B, is only read', async ({ demo }) => {
  const { page, look } = demo
  const restart = async (name: string): Promise<void> => {
    if (!(await page.getByLabel('The Echo of this demo').isVisible())) await page.getByText('Try another situation').click()
    await page.getByLabel('The Echo of this demo').selectOption(name)
    await press(page, 'Start the demo again with this Echo')
    await expect(page.locator('#stage-title')).toHaveText('Confirm that everything is ready')
  }
  await restart('stamped')
  await go(demo, (heading) => heading === 'This Echo already has the stamped U-Boot')
  await expect(page.getByRole('button', { name: /Open the way back/ })).toHaveCount(0)
  await look('stamped')
  await restart('copy-b-first')
  await go(demo, async () => (await page.locator('.error code').count()) > 0)
  await expect(page.locator('.error code')).toHaveText('E_BL2')
  await expect(page.locator('#stage-title')).toHaveText('This Echo begins with copy B of U-Boot')
  await expect(page.getByRole('button', { name: 'Check the backup and prepare the way back' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Open the way back/ })).toHaveCount(0)
  await look('begins-with-copy-b')
})

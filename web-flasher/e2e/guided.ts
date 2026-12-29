import { expect, test as base, type Page } from '@playwright/test'
import { spawn } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import type { Fault } from '../src/core/backend'
import cs from '../src/ui/lang/cs.json' with { type: 'json' }
import en from '../src/ui/lang/en.json' with { type: 'json' }
import { contrast, structure } from './checks'
import { cspViolations, watch, type Rig } from './harness'

const program = process.env.OPENDOT_FLASHER ?? fileURLToPath(new URL('../../tools/opendot-flasher/target/debug/opendot-flasher', import.meta.url))
const folder = process.env.OPENDOT_SHOTS_DIR
const LANGUAGES = { cs, en }
type Code = keyof typeof LANGUAGES

interface Guided {
  page: Page
  open: (code: Code) => Promise<Way>
}

class Way {
  titles: string[] = []
  reasons: string[] = []
  readonly text: typeof en

  constructor(
    readonly page: Page,
    readonly code: Code,
    readonly name: string,
  ) {
    this.text = LANGUAGES[code]
  }

  async restart(fault: Fault, speed = 60): Promise<void> {
    const pill = this.page.locator('.demo-pill')
    if (!(await pill.evaluate((element) => (element as HTMLDetailsElement).open))) await pill.locator('summary').click()
    await pill.getByLabel(this.text.demo.fault).selectOption(fault)
    await pill.getByLabel(this.text.demo.speed).selectOption(String(speed))
    await pill.getByRole('button', { name: this.text.demo.restart }).click()
    await pill.locator('summary').click()
    await expect(this.heading()).toHaveText(this.text.check.title)
    await expect.poll(() => this.page.evaluate(() => window.scrollY)).toBe(0)
    this.titles = []
    this.reasons = []
  }

  heading() {
    return this.page.locator('main h2').first()
  }

  async picture(title: string): Promise<void> {
    if (!folder) return
    mkdirSync(folder, { recursive: true })
    const at = String(this.titles.length).padStart(2, '0')
    const safe = title.normalize('NFD').replace(/[^A-Za-z0-9]+/g, '-').slice(0, 40)
    await this.page.screenshot({ path: join(folder, `${this.name}-${this.code}-${at}-${safe}.png`), fullPage: true })
  }

  async note(): Promise<string> {
    const title = (await this.heading().innerText()).trim()
    const { unplug, wait, replug } = this.text.plug
    if ([unplug.title, wait.title, replug.title].includes(title)) {
      const why = await this.page.locator('.card-step .why').innerText({ timeout: 500 }).catch(() => '')
      const reason = Object.entries(this.text.plug.why).find(([, text]) => text === why.trim())?.[0]
      if (reason && this.reasons.at(-1) !== reason) this.reasons.push(reason)
    }
    if (this.titles.at(-1) !== title) {
      this.titles.push(title)
      await this.picture(title)
    }
    return title
  }

  async press(title: string): Promise<void> {
    const { page, text } = this
    const quick = { timeout: 2000 }
    const dialog = page.locator('dialog[open]')
    if ((await dialog.count()) > 0) {
      const names = [text.install.dialog.confirm, text.stopped.cut.confirm, text.restore.dialog.confirm]
      for (const name of names) {
        const button = dialog.getByRole('button', { name, exact: true })
        if ((await button.count()) > 0) return button.click(quick)
      }
    }
    if (title === text.check.title) {
      for (const box of await page.locator('.points input').all()) await box.check(quick)
    }
    if (title === text.stopped.interrupted.title && (await page.getByText(text.stopped.codes.E_SILENT).count()) > 0) {
      return page.getByRole('button', { name: text.stopped.interrupted.button, exact: true }).click(quick)
    }
    if (title === text.done.waiting.title) return
    const card = page.locator('.card-step').filter({ has: page.getByRole('heading', { name: title, exact: true }) })
    const next = card.locator('.button.primary:enabled').first()
    if ((await next.count()) > 0) await next.click(quick)
  }

  async walk(ends: string[]): Promise<string> {
    const limit = Date.now() + 240000
    while (Date.now() < limit) {
      const title = await this.note()
      if (ends.includes(title)) return title
      await this.press(title).catch(() => undefined)
      await this.page.waitForTimeout(60)
    }
    throw new Error(`no end: ${this.titles.join(' > ')}`)
  }
}

base.describe.configure({ mode: 'parallel' })

const test = base.extend<{ guided: Guided }>({
  guided: async ({ page, browserName }, use, info) => {
    if (!existsSync(program)) throw new Error(`Build the program first: ${program}`)
    const scratch = mkdtempSync(join(tmpdir(), 'opendot-guided-e2e-'))
    const errors: string[] = []
    const rig = { requests: [], consoleErrors: errors } as unknown as Rig
    watch(page, rig)
    const ends: (() => Promise<void>)[] = []
    let origin = ''
    const open = async (code: Code): Promise<Way> => {
      const child = spawn(program, ['--demo', '--no-open', '--lang', code], {
        stdio: ['pipe', 'pipe', 'inherit'],
        env: { ...process.env, TMPDIR: scratch },
      })
      const lines = createInterface({ input: child.stdout })
      const link = await new Promise<string>((done, failed) => {
        lines.on('line', (line) => /^http:\/\/127\.0\.0\.1:[0-9]+\/#code=/.test(line) && done(line))
        child.once('exit', () => failed(new Error('the demo ended')))
      })
      ends.push(async () => {
        if (child.exitCode !== null) return
        const ended = new Promise((done) => child.once('exit', done))
        child.kill('SIGINT')
        await ended
      })
      origin = new URL(link).origin
      await page.goto(link)
      await expect(page.locator('html')).toHaveAttribute('lang', code)
      return new Way(page, code, info.title.replace(/[^A-Za-z0-9]+/g, '-'))
    }
    try {
      await use({ page, open })
      const last = (await page.locator('#stage-title').innerText()).trim()
      expect(await structure(page, ![cs.restored.title, en.restored.title].includes(last))).toEqual([])
      expect(await contrast(page)).toEqual([])
      if (browserName !== 'webkit') {
        expect(await cspViolations(page)).toEqual([])
        expect(errors).toEqual([])
      }
      expect(rig.requests.filter((url) => !url.startsWith(origin))).toEqual([])
      for (const end of ends.splice(0)) await end()
      expect(readdirSync(scratch)).toEqual([])
    } finally {
      for (const end of ends) await end()
      rmSync(scratch, { recursive: true, force: true })
    }
  },
})

for (const code of ['cs', 'en'] as const) {
  const text = LANGUAGES[code]

  test(`the whole way and back ${code}`, async ({ guided }) => {
    const way = await guided.open(code)
    const { page } = way
    await way.restart('none')
    await way.walk([text.done.started.title])
    expect(way.titles).not.toContain(text.stopped.title)
    expect(way.reasons).toEqual(['connect', 'backed-up', 'checked', 'start'])
    await page.getByRole('button', { name: text.done.key.show, exact: true }).click()
    await expect(page.locator('pre.key')).toHaveText(/^\s*[A-Za-z0-9+/]{43}=\s*$/)
    await way.picture('key')
    await expect(page.getByText(text.done.started.text, { exact: true })).toBeVisible()
    await way.picture('checked')
    const before = way.titles.length
    await page.getByRole('button', { name: text.app.restore, exact: true }).first().click()
    await expect(way.heading()).toHaveText(text.restore.title)
    await way.walk([text.restored.title])
    expect(way.titles.slice(before)).not.toContain(text.work.title.install)
    expect(way.titles).toContain(text.work.title.restore)
  })

  test(`a demo that starts again forgets the old answers ${code}`, async ({ guided }) => {
    const way = await guided.open(code)
    const { page } = way
    await way.restart('none')
    await page.locator('.points input').first().check()
    await way.restart('none')
    await expect(page.locator('.points input:checked')).toHaveCount(0)
    await way.walk([text.install.title])
    const name = page.getByLabel(text.install.ssid, { exact: true })
    const made = await name.inputValue()
    await name.fill('changed')
    await way.restart('none')
    await way.walk([text.install.title])
    await expect(name).toHaveValue(made)
  })

  for (const fault of ['missed-window', 'cable', 'power-cut'] as const) {
    test(`${fault} is got over ${code}`, async ({ guided }) => {
      const way = await guided.open(code)
      await way.restart(fault)
      await way.walk([text.done.started.title])
      expect(way.titles).toContain(fault === 'power-cut' ? text.stopped.interrupted.title : text.stopped.title)
    })
  }

  test(`other-firmware ends with nothing changed ${code}`, async ({ guided }) => {
    const way = await guided.open(code)
    await way.restart('other-firmware')
    await way.walk([text.stopped.title])
    await expect(guided.page.locator('main').getByText(text.stopped.differs)).toBeVisible()
    await expect(guided.page.locator('main').getByText(text.stopped.unchanged)).toBeVisible()
    await expect(guided.page.getByRole('button', { name: text.app.restore, exact: true })).toHaveCount(0)
  })

  test(`no-start is not called a success ${code}`, async ({ guided }) => {
    const way = await guided.open(code)
    await way.restart('no-start')
    await way.walk([text.done.unverified.title])
    expect(way.titles).not.toContain(text.done.started.title)
    await guided.page.getByRole('button', { name: text.app.restore, exact: true }).first().click()
    await expect(way.heading()).toHaveText(text.restore.title)
    await way.walk([text.restored.title])
  })
}

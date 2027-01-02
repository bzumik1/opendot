import { expect, test, type Page } from '@playwright/test'
import cs from '../src/ui/lang/cs.json' with { type: 'json' }
import en from '../src/ui/lang/en.json' with { type: 'json' }
import { bl2Loader } from '../testkit/bl2-loader'
import { mockSerial, type MockSerial, type SerialModel } from '../testkit/web-serial'
import { contrast, focusOnTitle, structure } from './checks'

type Texts = typeof en
type Echo = { __echo: MockSerial }

const firefox = 'Mozilla/5.0 (X11; Linux x86_64; rv:151.0) Gecko/20100101 Firefox/151.0'
const oldFirefox = 'Mozilla/5.0 (X11; Linux x86_64; rv:150.0) Gecko/20100101 Firefox/150.0'
const safari = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15'
const phone = 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36'
const jargon = /\bUSB\b|\bports?\b|loader|serial|flash|firmware|sériov|zavaděč/i

const errors = new WeakMap<Page, string[]>()

const first = (page: Page): Promise<void> =>
  expect(async () => {
    await page.clock.runFor(20)
    await expect(page.locator('#stage-title')).toBeVisible({ timeout: 500 })
  }).toPass()

const open = async (page: Page, model: Partial<SerialModel> = {}, code = 'en', path = '/contact/index.html', more = ''): Promise<void> => {
  const found: string[] = []
  errors.set(page, found)
  page.on('pageerror', (error) => found.push(error.message))
  page.on('console', (message) => message.type() === 'error' && found.push(message.text()))
  const given: SerialModel = { browser: 'chrome', serialNumber: false, ...model }
  await page.addInitScript(`window.__echo = (${mockSerial.toString()})(${JSON.stringify(given)}, ${bl2Loader.toString()}); Object.defineProperty(navigator, 'serial', { configurable: true, value: window.__echo.serial })`)
  await page.clock.install({ time: 0 })
  await page.goto(`${path}?lang=${code}${more}`)
  await page.clock.pauseAt(60000)
  await first(page)
}

const run = (page: Page, ms = 200): Promise<void> => page.clock.runFor(ms)
const echo = <T>(page: Page, call: (mock: MockSerial) => T): Promise<T> =>
  page.evaluate(`(${call.toString()})(window.__echo)`) as Promise<T>
const calls = (page: Page): Promise<ReturnType<MockSerial['calls']>> => page.evaluate(() => (window as unknown as Echo).__echo.calls())

const press = async (page: Page, name: string): Promise<void> => {
  await page.getByRole('button', { name, exact: true }).click()
  await run(page)
}

const look = async (page: Page, title: string, buttons = 1): Promise<void> => {
  await run(page, 100)
  await expect(page.locator('#stage-title')).toHaveText(title)
  expect(await page.locator('main .button.primary:visible').count(), title).toBe(buttons)
  expect(await structure(page), title).toEqual([])
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth), title).toBe(true)
  const words = await page.locator('main').evaluate((node) => `${node.textContent} ${[...node.querySelectorAll('[aria-label]')].map((part) => part.getAttribute('aria-label')).join(' ')}`)
  expect(words, title).not.toMatch(jargon)
  if (!words.includes(en.web.missed.firefox) && !words.includes(cs.web.missed.firefox)) expect(words, title).not.toContain('Firefox')
}

const rest = async (page: Page, t: Texts): Promise<void> => {
  await look(page, t.web.off.title)
  await press(page, t.web.off.button)
  await look(page, t.web.rest.title, 0)
  await run(page, 10000)
}

const countIn = async (page: Page, t: Texts): Promise<void> => {
  await look(page, t.web.ready.title)
  await press(page, t.web.ready.button)
  await expect(page.locator('.beat')).toHaveText('3')
  await expect(page.locator('#says')).toHaveText('3')
  await run(page, 800)
  await expect(page.locator('.beat')).toHaveText('2')
  await run(page, 2000)
  await expect(page.locator('.beat')).toHaveText(t.web.count.now)
  await expect(page.locator('#says')).toHaveText(t.web.count.now)
  await echo(page, (mock) => mock.power())
  await run(page, 700)
  await look(page, t.web.click.title)
  await expect(page.getByRole('button', { name: t.web.click.button })).toBeFocused()
}

const throughFirefox = async (page: Page, t: Texts): Promise<void> => {
  await look(page, t.web.check.title)
  await press(page, t.web.check.button)
  await rest(page, t)
  await countIn(page, t)
  await press(page, t.web.click.button)
  await look(page, t.web.hold.title, 0)
  await run(page, 4500)
  await look(page, t.web.answer.title, 0)
  await run(page, 7000)
  expect(await echo(page, (mock) => mock.allow())).toBe(true)
  await rest(page, t)
  await look(page, t.web.plug.title, 0)
  await echo(page, (mock) => mock.power())
  await run(page, 5500)
  await look(page, t.web.sent.title, 0)
  await expect(page.getByText(t.web.sent.confirmed)).toBeVisible()
  expect((await echo(page, (mock) => mock.images()[0]))?.length).toBe(3 * 8192 + 1)
  expect((await calls(page)).requests).toBe(1)
}

const throughChrome = async (page: Page, t: Texts): Promise<void> => {
  await look(page, t.web.check.title)
  await press(page, t.web.check.button)
  await rest(page, t)
  await look(page, t.web.pick.title)
  await expect(page.locator('main')).toContainText(t.web.plugNow.enter)
  await press(page, t.web.pick.button)
  await look(page, t.web.plugNow.title, 0)
  const card = await page.locator('.card-step').boundingBox()
  expect(card!.y).toBeGreaterThan(420)
  expect(card!.y + card!.height).toBeLessThan(820)
  await echo(page, (mock) => mock.power())
  await run(page, 5100)
  expect(await echo(page, (mock) => mock.pick())).toBe(true)
  await run(page, 500)
}

for (const [code, t] of [
  ['en', en],
  ['cs', cs as unknown as Texts],
] as const) {
  test.describe(`${code} in Firefox`, () => {
    test.use({ userAgent: firefox })

    test('one permission, then the page finds the Echo by itself', async ({ page }) => {
      await open(page, { browser: 'firefox' }, code)
      await throughFirefox(page, t)
      await expect(page.locator('html')).toHaveAttribute('lang', code)
      expect(errors.get(page)).toEqual([])
    })
  })

  test.describe(`${code} in Chrome`, () => {
    test('a fast person picks the Echo and the image is sent', async ({ page }) => {
      await open(page, {}, code)
      await throughChrome(page, t)
      await look(page, t.web.sent.title, 0)
      expect(errors.get(page)).toEqual([])
    })

    for (const serialNumber of [true, false]) {
      test(`confirmed too late, the next try works ${serialNumber ? 'without a click in the window' : 'with a new click'}`, async ({ page }) => {
        await open(page, { serialNumber }, code)
        await look(page, t.web.check.title)
        await press(page, t.web.check.button)
        await rest(page, t)
        await press(page, t.web.pick.button)
        await echo(page, (mock) => mock.power())
        await run(page, 5100)
        await page.evaluate(() => {
          const mock = (window as unknown as Echo).__echo
          mock.pick()
          mock.unplug()
        })
        await look(page, t.web.missed.title)
        await expect(page.getByText(t.web.missed.gone)).toBeVisible()
        await press(page, t.web.missed.button)
        await rest(page, t)
        await press(page, t.web.pick.button)
        await echo(page, (mock) => mock.power())
        await run(page, 5100)
        if (!serialNumber) expect(await echo(page, (mock) => mock.pick())).toBe(true)
        await run(page, 500)
        await look(page, t.web.sent.title, 0)
        const card = page.locator('.card-step')
        await expect(card.getByText(t.web.leftover)).toHaveCount(serialNumber ? 1 : 0)
        if (serialNumber) {
          expect((await card.boundingBox())!.y).toBeGreaterThan(420)
          await echo(page, (mock) => mock.cancel())
          await run(page)
          await expect(card.getByText(t.web.leftover)).toHaveCount(0)
        }
        expect(errors.get(page)).toEqual([])
      })
    }

    test('Enter too early closes the window and the next Enter opens it again', async ({ page }) => {
      await open(page, {}, code)
      await look(page, t.web.check.title)
      await press(page, t.web.check.button)
      await rest(page, t)
      await press(page, t.web.pick.button)
      await echo(page, (mock) => mock.power())
      await run(page, 2000)
      await echo(page, (mock) => mock.cancel())
      await run(page)
      await look(page, t.web.closed.title)
      await expect(page.getByRole('button', { name: t.web.closed.button })).toBeFocused()
      await page.keyboard.press('Enter')
      await run(page, 2800)
      await look(page, t.web.plugNow.title, 0)
      expect(await echo(page, (mock) => mock.pick())).toBe(true)
      await run(page, 500)
      await look(page, t.web.sent.title, 0)
      expect((await calls(page)).requests).toBe(2)
      expect(errors.get(page)).toEqual([])
    })

    test('a failure behind a window that is still open says so, and help too', async ({ page }) => {
      await open(page, { serialNumber: true }, code)
      await look(page, t.web.check.title)
      await press(page, t.web.check.button)
      await rest(page, t)
      await press(page, t.web.pick.button)
      await echo(page, (mock) => mock.power())
      await run(page, 5100)
      await page.evaluate(() => {
        const mock = (window as unknown as Echo).__echo
        mock.pick()
        mock.unplug()
      })
      await run(page)
      await press(page, t.web.missed.button)
      await rest(page, t)
      await press(page, t.web.pick.button)
      await page.evaluate(() => {
        const mock = (window as unknown as Echo).__echo
        mock.plug()
        mock.serial.addEventListener('connect', () => mock.unplug(), { once: true })
      })
      await run(page)
      const card = page.locator('.card-step')
      for (const title of [t.web.missed.title, t.web.off.title]) {
        await look(page, title)
        await expect(card.getByText(t.web.leftover)).toBeVisible()
        expect((await card.boundingBox())!.y).toBeGreaterThan(420)
        if (title === t.web.missed.title) await press(page, t.web.missed.button)
      }
      await echo(page, (mock) => mock.cancel())
      await run(page)
      await expect(card.getByText(t.web.leftover)).toHaveCount(0)
      expect(errors.get(page)).toEqual([])
    })

    test.describe('in a low window', () => {
      test.use({ viewport: { width: 1280, height: 600 } })

      test('what to do with the mouse and Enter is on the screen before the small window opens', async ({ page }) => {
        await open(page, {}, code)
        await look(page, t.web.check.title)
        await press(page, t.web.check.button)
        await rest(page, t)
        await look(page, t.web.pick.title)
        for (const words of [t.web.plugNow.mouse, t.web.plugNow.enter, t.web.plugNow.miss]) await expect(page.getByText(words)).toBeInViewport({ ratio: 1 })
        await expect(page.getByRole('button', { name: t.web.pick.button })).toBeInViewport({ ratio: 1 })
      })
    })

    test('the help is about this page', async ({ page }) => {
      await open(page, {}, code)
      await look(page, t.web.check.title)
      await press(page, t.app.help)
      await expect(page.getByRole('dialog').locator('summary')).toHaveText(Object.values(t.web.questions).map((entry) => entry.q))
      await page.getByRole('dialog').getByRole('button', { name: t.help.close }).click()
      await expect(page.getByRole('dialog')).toHaveCount(0)
    })

    test('the page offers Firefox only after three misses, and five end in help that leads on', async ({ page }) => {
      await open(page, {}, code)
      await look(page, t.web.check.title)
      await press(page, t.web.check.button)
      for (let miss = 1; miss <= 5; miss++) {
        await rest(page, t)
        await press(page, t.web.pick.button)
        await echo(page, (mock) => mock.cancel())
        await run(page)
        await press(page, t.web.closed.gone)
        await look(page, miss < 5 ? t.web.missed.title : t.web.help.title)
        await expect(page.getByText(t.web.missed.firefox)).toHaveCount(miss < 3 ? 0 : 1)
        await press(page, miss < 5 ? t.web.missed.button : t.web.help.button)
      }
      await look(page, t.web.off.title)
      expect(errors.get(page)).toEqual([])
    })
  })

  for (const written of [false, true]) {
    test(`${code}: a later start ${written ? 'after the first write' : 'before the first write'} says that it has one try`, async ({ page }) => {
      const only = written ? t.web.once.written : t.web.once.clean
      await open(page, {}, code, '/contact/index.html', `&why=checked${written ? '&written' : ''}`)
      await look(page, t.web.check.title)
      await press(page, t.web.check.button)
      await expect(page.getByText(t.plug.why.checked)).toBeVisible()
      await rest(page, t)
      await look(page, t.web.pick.title)
      await expect(page.getByText(only)).toBeInViewport({ ratio: 1 })
      await expect(page.getByText(t.web.plugNow.end)).toBeVisible()
      await expect(page.getByText(t.web.pick.again)).toHaveCount(0)
      await expect(page.locator('#says')).toHaveText(t.web.pick.title)
      expect(errors.get(page)).toEqual([])
    })

    test(`${code}: a stop ${written ? 'after' : 'before'} the first write offers only what the page can do`, async ({ page }) => {
      await open(page, {}, code, '/contact/index.html', `&stop=E_BL2${written ? '&written' : ''}`)
      await expect(page.locator('#stage-title')).toHaveText(t.ended.title)
      await expect(page.locator('main .notice')).toHaveText(t.ended.reason.missed)
      await expect(page.locator('main p').getByText(written ? t.ended.written.state : t.ended.clean.state)).toBeVisible()
      await expect(page.locator('main button')).toHaveText(written ? [] : [t.ended.clean.button])
      await expect(page.getByRole('button', { name: t.app.expert, exact: true })).toHaveCount(written ? 0 : 1)
      expect(await structure(page)).toEqual([])
      expect(errors.get(page)).toEqual([])
    })
  }

  test(`${code}: every stop offers only buttons that do something, and the help answers it`, async ({ page }) => {
    await open(page, {}, code, '/contact/index.html', '&stop=E_BL2')
    const title = page.locator('#stage-title')
    const buttons = page.locator('main button')
    for (const stop of [...Object.keys(t.stopped.codes).filter((key) => key.startsWith('E_')), 'E_ADDRESS', 'E_RETURN', 'E_INSTALLED', 'E_TOOL', 'E_DRYRUN', 'E_NEVER_SEEN']) {
      for (const [written, installed] of stop === 'E_INSTALLED' ? [[true, false]] : [[false, false], [true, false], [true, true]]) {
        for (const checks of [[], ['misc'], ['userdata'], ['opendot'], ['unnamed-data'], ['unread-block']]) {
          const at = `${stop} ${written} ${installed} ${checks.join()}`
          await page.evaluate(() => (window as unknown as { stopAt: (...values: unknown[]) => void }).stopAt('E_UNEXPECTED', [], false, false))
          await run(page, 50)
          await page.evaluate(([given, names, wrote, whole]) => (window as unknown as { stopAt: (...values: unknown[]) => void }).stopAt(given, names, wrote, whole), [stop, checks, written, installed] as const)
          await run(page, 50)
          const unfit = !written && (stop === 'E_BACKUP' ? checks.includes('unnamed-data') : checks.length > 0)
          const report = !written && stop !== 'E_BACKUP' && checks.some((check) => !['userdata', 'opendot'].includes(check)) ? [t.compat.open, t.compat.copy] : []
          await expect(buttons, at).toHaveText([...(installed ? [t.done.key.show] : []), ...(written || unfit ? [] : [t.ended.clean.button]), ...report])
          if (installed) {
            await press(page, t.done.key.show)
            await expect(page.locator('main .key'), at).toHaveText('a made-up key')
          }
          await press(page, t.app.help)
          await expect(page.getByRole('dialog').locator('details[open] summary'), at).toHaveText(unfit ? t.web.questions.other.q : t.web.questions.stop.q)
          await page.getByRole('dialog').getByRole('button', { name: t.help.close }).click()
          await run(page, 50)
        }
      }
    }
    await page.evaluate(() => (window as unknown as { stopAt: (...values: unknown[]) => void }).stopAt('E_BL2', [], false, false))
    await run(page, 50)
    await page.evaluate(() => Object.assign(window, { before: true }))
    await page.getByRole('button', { name: t.ended.clean.button }).click()
    await expect.poll(() => page.evaluate(() => 'before' in window)).toBe(false)
    await first(page)
    await expect(title).toBeVisible()
    expect(errors.get(page)).toEqual([])
  })

  test(`${code}: an Echo with other software is not offered another try`, async ({ page }) => {
    await open(page, {}, code, '/contact/index.html', '&stop=E_DEVICE&check=misc')
    await expect(page.locator('main .notice')).toHaveText(t.stopped.differs)
    await expect(page.locator('main li').getByText(t.ended.clean.unfit)).toBeVisible()
    await expect(page.getByRole('button', { name: t.ended.clean.button })).toHaveCount(0)
  })

  test(`${code}: during the last check the page does not lead away`, async ({ page }) => {
    await open(page, {}, code, '/contact/index.html', '&done')
    await expect(page.locator('#stage-title')).toHaveText(t.done.waiting.title)
    await expect(page.getByText(t.web.waiting)).toBeVisible()
    await expect(page.getByText(t.done.key.once)).toBeVisible()
    await expect(page.getByRole('button', { name: t.app.expert, exact: true })).toHaveCount(0)
    await page.locator('main').click()
    const asked = page.waitForEvent('dialog')
    const left = page.close({ runBeforeUnload: true })
    const dialog = await asked
    expect(dialog.type()).toBe('beforeunload')
    await dialog.accept()
    await left
  })

  test(`without a release no device is touched, in ${code}`, async ({ page }) => {
    await open(page, {}, code, '/')
    await run(page, 30000)
    await expect(page.locator('#stage-title')).toHaveText(t.web.none.title)
    await expect(page.locator('main button')).toHaveCount(0)
    expect(await calls(page)).toEqual({ requests: 0, getPorts: 0, listeners: 0, opens: 0 })
    expect(errors.get(page)).toEqual([])
  })

  for (const [name, userAgent, text] of [
    ['Safari', safari, t.web.cannot.text],
    ['Firefox before 151', oldFirefox, t.web.cannot.text],
    ['a phone', phone, t.web.cannot.phone],
  ] as const) {
    test.describe(`${code} in ${name}`, () => {
      test.use({ userAgent, viewport: { width: 360, height: 800 } })

      test('one screen says what to open instead', async ({ page }) => {
        if (name !== 'a phone') await page.addInitScript(() => void Object.defineProperty(Navigator.prototype, 'serial', { configurable: true, value: undefined }))
        if (name === 'a phone') await open(page, {}, code, '/web/index.html')
        else {
          await page.clock.install({ time: 0 })
          await page.goto(`/web/index.html?lang=${code}`)
          await page.clock.pauseAt(60000)
        }
        await look(page, t.web.cannot.title, 0)
        await expect(page.getByText(text)).toBeVisible()
        await expect(page.locator('main button')).toHaveCount(0)
      })
    })
  }
}

test.describe('narrow window, keyboard only, reduced motion', () => {
  test.use({ userAgent: firefox, viewport: { width: 360, height: 700 }, contextOptions: { reducedMotion: 'reduce' } })

  test('the whole first contact', async ({ page }) => {
    await open(page, { browser: 'firefox' }, 'cs')
    const t = cs as unknown as Texts
    const enter = async (name: string): Promise<void> => {
      const button = page.getByRole('button', { name, exact: true })
      for (let i = 0; i < 12 && !(await button.evaluate((node) => node === document.activeElement)); i++) await page.keyboard.press('Tab')
      await expect(button).toBeFocused()
      await page.keyboard.press('Enter')
      await run(page)
    }
    await look(page, t.web.check.title)
    expect(await contrast(page)).toEqual([])
    await enter(t.web.check.button)
    await focusOnTitle(page)
    await enter(t.web.off.button)
    await look(page, t.web.rest.title, 0)
    expect(await page.locator('.countdown .left').evaluate((node) => getComputedStyle(node).transitionDuration)).toBe('0s')
    await run(page, 10000)
    await enter(t.web.ready.button)
    await run(page, 2800)
    await echo(page, (mock) => mock.power())
    await run(page, 900)
    await look(page, t.web.click.title)
    await expect(page.getByRole('button', { name: t.web.click.button })).toBeFocused()
    await page.keyboard.press('Enter')
    await run(page, 4700)
    await look(page, t.web.answer.title, 0)
    await run(page, 3000)
    await echo(page, (mock) => mock.allow())
    await run(page)
    await focusOnTitle(page)
    await enter(t.web.off.button)
    await run(page, 10000)
    await look(page, t.web.plug.title, 0)
    await echo(page, (mock) => mock.power())
    await run(page, 5500)
    await look(page, t.web.sent.title, 0)
    expect(errors.get(page)).toEqual([])
  })
})

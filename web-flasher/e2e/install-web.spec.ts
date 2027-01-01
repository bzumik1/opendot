import { expect, test, type Page } from '@playwright/test'
import { equal, type Bytes } from '../src/core/bytes'
import cs from '../src/ui/lang/cs.json' with { type: 'json' }
import en from '../src/ui/lang/en.json' with { type: 'json' }
import { testRelease } from '../testkit/usb-release'
import { plugged, type Plugged } from './usb'

type Texts = typeof en

const LIMIT = 900000
const SLOW = 120000
const SYSTEM = 'system-cannoli-base.sqfs'
const FIT = 'cannoli-612.itb'

const person = (page: Page, hands: Plugged, t: Texts, folder: string, allowed: 'all' | 'none'): ((title: string) => Promise<void>) => {
  const { echo, asking, pick, cancel } = hands
  const asked = [t.web.pick.title, t.web.plugNow.title, t.allow.title]
  let saved = ''
  const press = (name: string): Promise<void> => page.getByRole('button', { name, exact: true }).click()
  const choose = async (button: string, before: () => void = () => {}): Promise<void> => {
    await press(button)
    await expect.poll(asking).toBe(true)
    before()
    let picked = false
    const goesOn = async (): Promise<boolean> => allowed === 'all' && !asked.includes((await page.locator('#stage-title').textContent()) ?? '')
    await expect.poll(async () => (picked ||= await pick()) || goesOn(), { timeout: SLOW }).toBe(true)
    if (!picked) await cancel()
  }
  const acts: Record<string, () => Promise<void>> = {
    [t.check.title]: async () => {
      for (const box of await page.getByRole('checkbox').all()) await box.check()
      await page.getByRole('button', { name: t.check.button, exact: true }).click({ timeout: SLOW })
    },
    [t.web.off.title]: async () => {
      echo.unplug()
      await press(t.web.off.button)
    },
    [t.web.pick.title]: () => choose(t.web.pick.button, echo.plug),
    [t.web.plug.title]: async () => echo.plug(),
    [t.allow.title]: () => choose(t.allow.button),
    [t.backup.title]: () => press(t.web.backup.button),
    [t.web.form.title]: async () => {
      await page.getByLabel(t.install.ssid, { exact: true }).fill('Test network')
      await page.getByLabel(t.install.password, { exact: true }).fill('test password')
      await press(t.web.form.button)
      await press(t.web.form.dialog.confirm)
    },
    [t.save.title]: async () => {
      const download = page.waitForEvent('download')
      await press(t.save.button)
      saved = `${folder}/backup.tar`
      await (await download).saveAs(saved)
    },
    [t.show.title]: () => page.getByLabel(t.show.button).setInputFiles(saved),
    [t.plug.replug.title]: async () => echo.plug(),
  }
  return async (title) => acts[title]?.()
}

const install = async (page: Page, hands: Plugged, t: Texts, folder: string, allowed: 'all' | 'none'): Promise<string[]> => {
  const act = person(page, hands, t, folder, allowed)
  const heading = page.locator('#stage-title')
  const titles: string[] = []
  for (const end = Date.now() + LIMIT; Date.now() < end; await page.waitForTimeout(100)) {
    const title = (await heading.textContent()) ?? ''
    if (title === titles.at(-1)) continue
    titles.push(title)
    if (title === t.done.started.title) return titles
    if ([t.ended.title, t.web.missed.title, t.stopped.unconfirmed.title, t.done.unchecked.title, t.done.unverified.title].includes(title)) {
      const details = await page.locator('details.technical pre').textContent()
      throw new Error(`the page stopped after ${JSON.stringify(titles)}: ${details}\n${JSON.stringify(hands.echo.seen())}`)
    }
    await act(title)
  }
  throw new Error(`the installation did not end: ${JSON.stringify(titles)}`)
}

for (const [code, allowed, t] of [['cs', 'all', cs], ['en', 'none', en]] as const) {
  test(`${code}: a whole installation with ${allowed === 'all' ? 'everything allowed in advance' : 'a question for every stage'}`, async ({ page }, info) => {
    test.setTimeout(LIMIT + SLOW)
    const errors: string[] = []
    page.on('pageerror', (error) => errors.push(error.message))
    page.on('console', (message) => message.type() === 'error' && errors.push(message.text()))
    const hands = await plugged(page, { allowed, window: 5000, boot: 200, trial: allowed === 'all' ? 15000 : 75000 })
    const { echo } = hands
    const { files } = testRelease()
    const holds = (volume: string, role: string): boolean => {
      const wanted = (files.get(role) ?? files.get(`file-${role}`)) as Bytes
      return equal(echo.volume(volume).subarray(0, wanted.length), wanted)
    }
    try {
      echo.plug()
      await page.goto(`/echo/index.html?lang=${code}`)
      const titles = await install(page, hands, t, info.outputPath(), allowed)
      expect(titles.filter((title) => title === t.web.off.title).length).toBe(allowed === 'all' ? 4 : 5)
      for (const slot of ['a', 'b']) {
        expect(holds(`system_${slot}`, SYSTEM), `system_${slot}`).toBe(true)
        expect(holds(`boot_${slot}`, FIT), `boot_${slot}`).toBe(true)
        expect(holds(`uboot_${slot}`, `uboot_${slot}`), `uboot_${slot}`).toBe(true)
      }
      const writes = echo.seen().filter((event) => event.startsWith('installer flash write'))
      expect(writes.map((event) => event.split(' ').slice(2, 4).join(' '))).toEqual(['write system_b', 'write boot_b', 'write cache', 'write system_a', 'write boot_a', 'write cache', expect.stringMatching(/^write-pair/)])
      expect(echo.seen().filter((event) => event.startsWith('opendot ') && /normal|trial$/.test(event))).toEqual(['opendot b normal', 'opendot a trial', 'opendot b normal'])
      expect(errors).toEqual([])
    } finally {
      await echo.dispose()
    }
  })
}

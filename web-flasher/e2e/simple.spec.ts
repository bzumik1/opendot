import { expect, test, type Page } from '@playwright/test'
import cs from '../src/ui/lang/cs.json' with { type: 'json' }
import en from '../src/ui/lang/en.json' with { type: 'json' }
import { contrast, structure } from './checks'
import { disks, KEY, mockCompanion, plug, state, working } from './mock'

const primaries = (page: Page): Promise<number> => page.locator('main .button.primary:visible').count()
const fits = (page: Page): Promise<boolean> => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)

const look = async (page: Page, title: string, buttons: number): Promise<void> => {
  await expect(page.locator('#stage-title')).toHaveText(title)
  expect(await primaries(page), title).toBe(buttons)
  expect(await structure(page, !['Return the original software', 'Bringing the original software back', 'The original software is back'].includes(title)), title).toEqual([])
  expect(await fits(page), title).toBe(true)
  await expect(page.locator('[style]')).toHaveCount(0)
}

const press = (page: Page, name: string): Promise<void> => page.getByRole('button', { name, exact: true }).click()
const goes = (actions: unknown[]): unknown[] => actions.map((action) => (action as { do?: unknown }).do)
const stop = (code: string, kind: 'retry' | 'plug' | 'help' | 'restore', checks: string[] = [], interrupted = false) => ({ code, kind, checks, interrupted })
const ended = (started: boolean, reserve: 'checked' | 'unknown' | 'waiting') => state({ screen: 'done', stage: 4, canRestore: true, result: { started, reserve, name: 'opendot-1a2b3c' } })
const twice = (page: Page, selector: string): Promise<void> =>
  page.locator(selector).first().evaluate((element) => {
    ;(element as HTMLButtonElement).click()
    ;(element as HTMLButtonElement).click()
  })

for (const width of [1280, 360]) {
  test(`the whole way at ${width} px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 })
    const errors: string[] = []
    page.on('pageerror', (error) => errors.push(error.message))
    page.on('console', (message) => message.type() === 'error' && errors.push(message.text()))
    const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }))
    await mock.open()

    await look(page, 'Before you start', 1)
    expect(await contrast(page)).toEqual([])
    const go = page.getByRole('button', { name: 'Continue' })
    await expect(go).toBeDisabled()
    for (const box of await page.getByRole('checkbox').all()) await box.check()
    mock.reply(() => plug(2, 'connect', 'unplug'))
    await go.click()

    await look(page, 'Unplug the power', 1)
    await expect(page.locator('#stage-title')).toBeFocused()
    mock.reply(() => plug(2, 'connect', 'wait'))
    await press(page, 'I unplugged the power')
    await look(page, 'Wait a moment', 0)
    await expect(page.locator('.countdown')).toBeVisible()
    await mock.show(plug(2, 'connect', 'replug'))
    await look(page, 'Connect the power now', 0)
    await mock.show(plug(2, 'connect', 'found'))
    await look(page, 'The Echo is there', 0)
    await mock.show(working(2, 'flasher', 300))
    await look(page, 'Connecting', 0)

    await mock.show(state({ screen: 'backup', stage: 3 }))
    await look(page, 'Back up the Echo', 1)
    mock.reply(() => working(3, 'reading', 420))
    await press(page, 'Make the backup')
    await look(page, 'Making the backup', 0)
    await expect(page.getByText('42 %')).toBeVisible()
    await expect(page.getByText('Do not disconnect anything')).toHaveCount(0)

    await mock.show(state({ screen: 'second', stage: 3, disks }))
    await look(page, 'Keep a second copy', 1)
    await expect(page.getByRole('button', { name: 'Copy to this disk' })).toBeDisabled()
    const skip = page.getByRole('button', { name: 'Continue without a second copy' })
    await skip.click()
    await expect(page.getByRole('dialog')).toContainText('lost for good')
    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(skip).toBeFocused()
    await page.getByRole('radio', { name: /Backup disk/ }).check()
    mock.reply(() => state({ screen: 'install', stage: 4, copied: 'done' }))
    await press(page, 'Copy to this disk')
    await look(page, 'Install OpenDot', 1)
    await expect(page.getByText(en.copied.done)).toBeVisible()
    await press(page, 'Install OpenDot')
    await expect(page.getByLabel('Wi-Fi name')).toBeFocused()
    await expect(page.getByLabel('Wi-Fi name')).toHaveAttribute('aria-invalid', 'true')
    await page.getByLabel('Wi-Fi name').fill('home')
    await page.getByLabel('Wi-Fi password', { exact: true }).fill('short')
    await press(page, 'Install OpenDot')
    await expect(page.getByText('The password needs at least 8 characters.')).toBeVisible()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await page.getByLabel('Wi-Fi password', { exact: true }).fill('a long password')
    await press(page, 'Show the password')
    await expect(page.getByLabel('Wi-Fi password', { exact: true })).toHaveAttribute('type', 'text')
    await press(page, `${cs.language.short}, ${cs.language.name}`)
    await press(page, 'EN, English')
    await expect(page.getByLabel('Wi-Fi name')).toHaveValue('home')
    await expect(page.getByLabel('Wi-Fi password', { exact: true })).toHaveValue('a long password')
    await expect.poll(() => mock.actions.flatMap((action) => (action.type === 'language' ? [action.code] : []))).toEqual(['cs', 'en'])
    await press(page, 'Install OpenDot')
    mock.reply(() => working(4, 'way-back', 300))
    await page.getByRole('dialog').getByRole('button', { name: 'Install', exact: true }).click()
    await look(page, 'Installing OpenDot', 0)
    await expect(page.getByText(en.work.part['way-back'])).toBeVisible()

    await mock.show(plug(4, 'backed-up', 'unplug', 0))
    await look(page, 'Unplug the power', 1)
    await expect(page.getByText(en.plug.why['backed-up'])).toBeVisible()
    mock.reply(() => working(4, 'system', 500, true, { canRestore: true }))
    await press(page, 'I unplugged the power')
    await look(page, 'Installing OpenDot', 0)
    await expect(page.getByText('Do not disconnect anything')).toBeVisible()
    await expect(page.getByRole('button', { name: 'Expert mode' })).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Return the original software' })).toHaveCount(0)

    await mock.show(plug(4, 'checked', 'unplug', 0, { canRestore: true }))
    await look(page, 'Unplug the power', 1)
    await mock.show(plug(4, 'start', 'unplug', 0, { canRestore: true }))
    await mock.show(working(4, 'starting', 900, false, { canRestore: true }))
    await look(page, 'Installing OpenDot', 0)

    await mock.show(state({ screen: 'done', stage: 4, canRestore: true, copied: 'done', result: { started: true, reserve: 'checked', name: 'opendot-1a2b3c' } }))
    await look(page, 'OpenDot is running', 1)
    await expect(page.locator('pre.key')).toHaveCount(0)
    mock.reply(() => null)
    await press(page, 'Show the key')
    await expect(page.locator('pre.key')).toHaveText(KEY)
    expect(await primaries(page)).toBe(1)
    await press(page, 'Copy the key')
    await expect(page.getByText('Copied')).toBeVisible()
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(KEY)
    await press(page, 'Hide the key')
    await expect(page.locator('pre.key')).toHaveCount(0)

    mock.reply(() => state({ screen: 'restore', stage: 4, canRestore: true }))
    await press(page, 'Return the original software')
    await look(page, 'Return the original software', 1)
    await press(page, 'Return the original software')
    mock.reply(() => working(4, 'restoring', 100, true, { canRestore: true, restoring: true }))
    await page.getByRole('dialog').getByRole('button', { name: 'Yes, return it' }).click()
    await look(page, 'Bringing the original software back', 0)
    await mock.show(state({ screen: 'restored', stage: 4 }))
    await look(page, 'The original software is back', 0)

    expect(goes(mock.actions.filter((action) => action.type === 'simple'))).toEqual([
      { go: 'check', confirm: ['unit', 'cable', 'only', 'power', 'stay', 'loss'] },
      { go: 'unplugged' },
      { go: 'backup' },
      { go: 'second', disk: 'b' },
      { go: 'install', ssid: 'home', password: 'a long password' },
      { go: 'unplugged' },
      { go: 'restore-ask' },
      { go: 'restore', sure: true },
    ])
    expect(errors).toEqual([])
  })
}

test('a stop shows one sentence and one next action', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 800 })
  const stopped = (code: string, kind: 'retry' | 'plug' | 'help' | 'restore', checks: string[] = []) =>
    state({ screen: 'stopped', stage: 3, problem: stop(code, kind, checks) })
  const mock = await mockCompanion(page, stopped('E_LINK', 'retry'))
  await mock.open()
  await look(page, 'The installation stopped', 1)
  await expect(page.locator('main').getByText('The connection to the Echo was lost.')).toBeVisible()
  await press(page, 'Try again')
  await mock.show(stopped('E_SOMETHING_NEW', 'plug'))
  await expect(page.locator('main').getByText('Something went wrong.')).toBeVisible()
  await press(page, 'I unplugged the power')
  await mock.show(stopped('E_DEVICE', 'help', ['misc', 'volume-table']))
  await expect(page.locator('main').getByText('Nothing was changed.')).toBeVisible()
  await expect(page.locator('main').getByText(en.stopped.earlier)).toBeVisible()
  await page.getByText('Details', { exact: true }).click()
  await expect(page.locator('.technical pre')).toContainText('misc, volume-table')
  await press(page, 'Open help')
  await expect(page.getByRole('dialog').locator('details')).toHaveCount(13)
  await expect(page.getByRole('dialog').locator('details[open]')).toHaveAttribute('data-entry', 'other')
  await expect(page.locator('details[data-entry=other] summary')).toBeFocused()
  await press(page, 'Close')
  await mock.show(stopped('E_FLASH', 'restore'))
  await press(page, 'Return the original software')
  await expect.poll(() => goes(mock.actions)).toEqual([{ go: 'retry' }, { go: 'unplugged' }, { go: 'restore-ask' }])
})

for (const [language, text] of [['en', en], ['cs', cs]] as const) {
  for (const check of ['boot_a', 'unread-block']) {
    test(`an uncertain backup says how to make a new one (${language}, ${check})`, async ({ page }) => {
      const mock = await mockCompanion(page, state({ screen: 'stopped', stage: 3, problem: stop('E_BACKUP', 'retry', [check]) }), { lang: language })
      await mock.open()
      await look(page, text.stopped.title, 1)
      await expect(page.locator('main .notice')).toHaveText(`${text.stopped.uncertain.text} ${text.stopped.unchanged}`)
      await expect(page.locator('main').getByText(text.stopped.uncertain.next)).toBeVisible()
      await expect(page.getByText(text.stopped.retry.next)).toHaveCount(0)
      await press(page, text.stopped.retry.button)
      expect(goes(mock.actions)).toContainEqual({ go: 'retry' })
    })
  }
}

for (const [language, text] of [['en', en], ['cs', cs]] as const) {
  for (const checks of [['unnamed-data'], ['unnamed-data', 'boot_a']]) {
    test(`data that belongs to nothing known offers only the help (${language}, ${checks.join(', ')})`, async ({ page }) => {
      const mock = await mockCompanion(page, state({ screen: 'stopped', stage: 3, problem: stop('E_BACKUP', 'help', checks) }), { lang: language })
      await mock.open()
      await look(page, text.stopped.title, 1)
      await expect(page.locator('main .notice')).toHaveText(`${text.stopped.unnamed.text} ${text.stopped.unchanged}`)
      await expect(page.locator('main').getByText(text.stopped.unnamed.next)).toBeVisible()
      await expect(page.getByText(text.stopped.uncertain.next)).toHaveCount(0)
      await expect(page.getByRole('button', { name: text.stopped.retry.button })).toHaveCount(0)
      await press(page, text.stopped.help.button)
      const open = page.getByRole('dialog').locator('details[open]')
      await expect(open).toHaveAttribute('data-entry', 'unnamed')
      await expect(open).toContainText(text.help.unnamed.a)
    })
  }
}

for (const [language, text] of [['en', en], ['cs', cs]] as const) {
  for (const [check, reason] of [['opendot', text.ended.reason.present], ['userdata', text.ended.reason.leftover]] as const) {
    test(`an Echo with an earlier installation gets its own help and no report (${language}, ${check})`, async ({ page }) => {
      const mock = await mockCompanion(page, state({ screen: 'stopped', stage: 3, problem: stop('E_DEVICE', 'help', [check]) }), { lang: language })
      await mock.open()
      await look(page, text.stopped.title, 1)
      await expect(page.locator('main .notice')).toHaveText(reason)
      await expect(page.locator('main').getByText(text.stopped.earlier)).toBeVisible()
      await expect(page.locator('details.compat')).toHaveCount(0)
      await press(page, text.stopped.help.button)
      const open = page.getByRole('dialog').locator('details[open]')
      await expect(open).toHaveAttribute('data-entry', 'earlier')
      await expect(open).toContainText(text.help.earlier.a)
    })
  }
}

test('a result that was not verified leads to the help and hides the next steps', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'done', stage: 4, result: { started: false, reserve: 'waiting', name: 'opendot-1a2b3c' } }))
  await mock.open()
  await look(page, 'We could not verify that OpenDot started', 1)
  await expect(page.locator('main .button.primary')).toHaveText('Open help')
  await expect(page.getByRole('button', { name: 'Show the key' })).not.toHaveClass(/primary/)
  await expect(page.getByText('Add it to Home Assistant')).toHaveCount(0)
  await expect(page.getByText('What does not work yet')).toHaveCount(0)
  await press(page, 'Open help')
  await expect(page.getByRole('dialog').locator('details[open]')).toHaveAttribute('data-entry', 'unverified')
  await press(page, 'Close')
  await press(page, 'Show the key')
  await expect(page.locator('pre.key')).toHaveText(KEY)
  expect(await primaries(page)).toBe(1)
})

test('the two results that arrive as stops have their own help and no retry', async ({ page }) => {
  const stopped = (code: string) => state({ screen: 'stopped', stage: 4, canRestore: true, problem: stop(code, 'help') })
  const mock = await mockCompanion(page, stopped('E_ADDRESS'))
  await mock.open()
  await look(page, en.stopped.address.title, 1)
  await expect(page.locator('.echo')).toHaveAttribute('data-light', 'idle')
  await expect(page.getByRole('button', { name: 'Try again' })).toHaveCount(0)
  await expect(page.locator('main .button.primary')).toHaveText('Open help')
  await expect(page.getByRole('button', { name: 'Show the key' })).not.toHaveClass(/primary/)
  await press(page, 'Open help')
  await expect(page.getByRole('dialog').locator('details[open]')).toHaveAttribute('data-entry', 'address')
  await press(page, 'Close')
  await press(page, 'Show the key')
  await expect(page.locator('pre.key')).toHaveText(KEY)
  await mock.show(stopped('E_RETURN'))
  await look(page, en.stopped.unconfirmed.title, 1)
  await expect(page.getByRole('button', { name: 'Try again' })).toHaveCount(0)
  await press(page, 'Open help')
  await expect(page.getByRole('dialog').locator('details[open]')).toHaveAttribute('data-entry', 'return')
  await press(page, 'Close')
  await mock.show(stopped('E_BACKUP'))
  await press(page, 'Open help')
  await expect(page.getByRole('dialog').locator('details[open]')).toHaveAttribute('data-entry', 'stop')
})

test('an interrupted write offers the retry first and asks twice about a cut', async ({ page }) => {
  const interrupted = state({ screen: 'stopped', stage: 4, canRestore: true, problem: stop('E_POWER', 'plug', [], true) })
  const mock = await mockCompanion(page, interrupted)
  await mock.open()
  await look(page, en.stopped.interrupted.title, 1)
  await expect(page.locator('main').getByText(en.stopped.interrupted.text)).toBeVisible()
  await expect(page.getByText(en.stopped.plug.next)).toHaveCount(0)
  await expect(page.locator('main .button.primary')).toHaveText(en.stopped.retry.button)
  await press(page, en.stopped.retry.button)
  mock.refuse('E_CONFIRM')
  await press(page, en.stopped.interrupted.button)
  const dialog = page.getByRole('dialog')
  await expect(dialog).toHaveAccessibleDescription(en.stopped.cut.text)
  await press(page, en.stopped.cut.cancel)
  await expect(dialog).toHaveCount(0)
  expect(goes(mock.actions)).toEqual([{ go: 'retry' }, { go: 'unplugged' }])
  mock.refuse('E_CONFIRM')
  await press(page, en.stopped.interrupted.button)
  await press(page, en.stopped.cut.confirm)
  await expect.poll(() => goes(mock.actions).at(-1)).toEqual({ go: 'unplugged', sure: true })
  expect(mock.actions.at(-1)).toMatchObject({ rev: 1 })
  await mock.show(state({ screen: 'stopped', stage: 4, problem: stop('E_POWER', 'plug') }))
  await look(page, en.stopped.title, 1)
  await expect(page.locator('main').getByText(en.stopped.plug.next)).toBeVisible()
})

test('a dialog closes when the view behind it changes', async ({ page }) => {
  const interrupted = state({ screen: 'stopped', stage: 4, problem: stop('E_POWER', 'plug', [], true) })
  const mock = await mockCompanion(page, interrupted)
  await mock.open()
  mock.refuse('E_CONFIRM')
  await press(page, en.stopped.interrupted.button)
  await expect(page.getByRole('dialog')).toBeVisible()
  await mock.show(interrupted)
  await page.waitForTimeout(200)
  await expect(page.getByRole('dialog')).toBeVisible()
  await mock.show(state({ screen: 'stopped', stage: 4, problem: stop('E_LINK', 'retry') }))
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await press(page, 'Expert mode')
  await expect(page.getByRole('dialog')).toBeVisible()
  await mock.show(state({ screen: 'backup', stage: 3 }))
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('two clicks send one action and a late answer is ignored', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'backup', stage: 3 }), { demo: true })
  await mock.open()
  mock.hold()
  await twice(page, 'main .button.primary')
  await expect(page.locator('main .button.primary')).toBeDisabled()
  expect(goes(mock.actions)).toEqual([{ go: 'backup' }])
  mock.answer()
  await expect(page.locator('main .button.primary')).toBeEnabled()
  mock.hold()
  mock.refuse('E_DISK')
  await press(page, en.backup.button)
  await expect.poll(() => mock.actions.length).toBe(2)
  await mock.show(state({ screen: 'second', stage: 3, disks }))
  mock.answer()
  await page.waitForTimeout(200)
  await expect(page.locator('.banner.error')).toHaveCount(0)
  mock.hold()
  await page.getByRole('radio').first().check()
  await press(page, en.second.button)
  await mock.show(state({ screen: 'backup', stage: 3 }))
  await press(page, en.backup.button)
  await expect.poll(() => mock.actions.length).toBe(4)
  mock.answer(1)
  await page.waitForTimeout(200)
  await expect(page.locator('main .button.primary')).toBeDisabled()
  mock.answer()
  await expect(page.locator('main .button.primary')).toBeEnabled()
})

test('a failed action is explained and its code is the first line of the details', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'backup', stage: 3 }))
  await mock.open()
  mock.refuse('E_DISK')
  await press(page, en.backup.button)
  await expect(page.locator('.banner.error')).toContainText(en.stopped.codes.E_DISK)
  await expect(page.locator('main')).not.toContainText(/E_[A-Z]/, { useInnerText: true })
  await page.getByText('Details', { exact: true }).click()
  await expect(page.locator('.technical pre')).toHaveText(/^Code: E_DISK\nstep 1/)
})

test('the second screen says that the copy is lost and drops a disk that went away', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'second', stage: 3, copied: 'lost', disks: [disks[0]!] }))
  await mock.open()
  await expect(page.getByRole('alert')).toHaveText(en.second.lost)
  await expect(page.getByRole('radio')).toBeChecked()
  await mock.show(state({ screen: 'second', stage: 3, disks: [disks[1]!] }))
  await expect(page.getByRole('radio')).not.toBeChecked()
  await expect(page.getByRole('button', { name: en.second.button })).toBeDisabled()
  await mock.show(state({ screen: 'install', stage: 4, copied: 'lost' }))
  await expect(page.getByText(en.copied.lost)).toHaveCount(0)
})

test('only a started result completes the steps and a running check holds back the rest', async ({ page }) => {
  const mock = await mockCompanion(page, ended(true, 'waiting'))
  await mock.open()
  const last = page.locator('.flow li[data-step="4"]')
  await look(page, en.done.waiting.title, 1)
  await expect(last).toHaveAttribute('data-mark', 'current')
  await expect(page.getByRole('button', { name: en.done.key.show })).toBeVisible()
  await expect(page.getByText(en.done.ha.title)).toHaveCount(0)
  await expect(page.getByText(en.done.limits.title)).toHaveCount(0)
  await expect(page.getByRole('button', { name: en.app.restore })).toHaveCount(0)
  await press(page, en.done.key.show)
  await expect(page.locator('pre.key')).toHaveText(KEY)
  await mock.show(ended(true, 'checked'))
  await expect(last).toHaveAttribute('data-mark', 'done')
  await expect(page.locator('pre.key')).toHaveCount(0)
  await expect(page.getByText(en.done.ha.title)).toBeVisible()
  await expect(page.getByRole('button', { name: en.app.restore })).toBeVisible()
  await mock.show(ended(true, 'unknown'))
  await expect(last).toHaveAttribute('data-mark', 'current')
  await mock.show(ended(false, 'unknown'))
  await expect(last).toHaveAttribute('data-mark', 'current')
})

test('a new session starts with empty fields and the demo fills in made up ones', async ({ page }) => {
  const check = state({ screen: 'check', stage: 1 })
  const mock = await mockCompanion(page, check)
  await mock.open()
  await page.getByRole('checkbox').first().check()
  mock.renew(check)
  await expect(page.getByRole('checkbox').first()).not.toBeChecked()

  const demo = await page.context().browser()!.newPage({ baseURL: new URL(page.url()).origin })
  const second = await mockCompanion(demo, state({ screen: 'install', stage: 4 }), { demo: true })
  await second.open()
  await expect(demo.getByLabel(en.install.ssid)).toHaveValue('OpenDot demo')
  await expect(demo.getByLabel(en.install.password, { exact: true })).toHaveValue('demo password')
  await expect(demo.getByText(en.install.demo)).toBeVisible()
  await demo.getByLabel(en.install.ssid).fill('other')
  second.renew(state({ screen: 'install', stage: 4 }))
  await expect(demo.getByLabel(en.install.ssid)).toHaveValue('OpenDot demo')
  await demo.close()
})

test('a found Echo gives no reason any more', async ({ page }) => {
  const mock = await mockCompanion(page, plug(2, 'connect', 'found'))
  await mock.open()
  await expect(page.locator('main').getByText(en.plug.found.text)).toBeVisible()
  await expect(page.getByText(en.plug.why.connect)).toHaveCount(0)
})

test('a restart of the power hides the other ways and shows no frozen time', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'backup', stage: 3 }))
  await mock.open()
  const expert = page.getByRole('button', { name: en.app.expert, exact: true })
  const restore = page.getByRole('button', { name: en.app.restore, exact: true })
  await expect(expert).toBeVisible()
  await press(page, en.app.expert)
  await expect(page.getByRole('dialog')).toBeVisible()
  for (const phase of ['unplug', 'wait', 'replug', 'found'] as const) {
    await mock.show(plug(2, 'connect', phase))
    await expect(page.locator('#stage-title')).toHaveText(en.plug[phase].title)
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(expert).toHaveCount(0)
    await expect(restore).toHaveCount(0)
    await expect(page.getByText(/112/)).toHaveCount(0)
  }
  await mock.show(working(2, 'flasher', 100))
  await expect(expert).toHaveCount(0)
  await mock.show(plug(4, 'checked', 'unplug', 0, { canRestore: true }))
  await expect(page.locator('#stage-title')).toHaveText(en.plug.unplug.title)
  await expect(restore).toHaveCount(0)
  await mock.show(state({ screen: 'restored', stage: 4 }))
  await expect(page.locator('#stage-title')).toHaveText(en.restored.title)
  await expect(expert).toHaveCount(0)
})

test('the connection is not judged after the cable stopped to matter', async ({ page }) => {
  const mock = await mockCompanion(page, working(4, 'verify', 500))
  await mock.open()
  const pill = page.locator('.pill')
  await expect(pill).toHaveText(en.pill.waiting)
  const stopped = (code: string) => state({ screen: 'stopped', stage: 4, problem: stop(code, 'help') })
  for (const next of [working(4, 'starting', 850), ended(true, 'checked'), stopped('E_ADDRESS'), stopped('E_RETURN'), state({ screen: 'restored', stage: 4 })]) {
    await mock.show(working(4, 'verify', 500))
    await expect(pill).toBeVisible()
    await mock.show(next)
    await expect(pill).toHaveCount(0)
  }
  await mock.drop(4000)
  await expect(pill).toHaveText(en.pill.lost)
})

test('the second copy as a session has no way to cancel the return', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'restore', stage: 4, canRestore: true, recovery: true }))
  await mock.open()
  const cancel = page.getByRole('button', { name: en.restore.cancel, exact: true })
  await expect(page.getByRole('button', { name: en.restore.button, exact: true })).toBeVisible()
  await expect(cancel).toHaveCount(0)
  await mock.show(state({ screen: 'restore', stage: 4, canRestore: true }))
  await expect(cancel).toBeVisible()
})

test('results and changed instructions are announced once and seconds are not', async ({ page }) => {
  const mock = await mockCompanion(page, plug(2, 'connect', 'wait', 7))
  await mock.open()
  const says = page.locator('#says')
  await expect(says).toHaveAttribute('role', 'status')
  await expect(says).toHaveText(`${en.plug.wait.title} ${en.plug.wait.text} ${en.plug.usb}`)
  await page.evaluate(() => {
    const seen: string[] = []
    Object.assign(window, { seen })
    new MutationObserver(() => seen.push(document.getElementById('says')!.textContent!.trim())).observe(document.getElementById('says')!, { childList: true, characterData: true, subtree: true })
  })
  await mock.show(plug(2, 'connect', 'wait', 6))
  await mock.show(plug(2, 'connect', 'wait', 5))
  await mock.show(ended(true, 'waiting'))
  await press(page, en.app.help)
  await mock.show(ended(true, 'checked'))
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await mock.show(state({ screen: 'stopped', stage: 4, problem: stop('E_POWER', 'plug', [], true) }))
  await expect(says).toHaveText(`${en.stopped.interrupted.title} ${en.stopped.interrupted.text}`)
  await mock.show(state({ screen: 'stopped', stage: 4, problem: stop('E_LINK', 'retry') }))
  await expect(says).toContainText(en.stopped.codes.E_LINK)
  expect(await page.evaluate(() => (window as unknown as { seen: string[] }).seen)).toEqual([
    `${en.done.waiting.title} ${en.done.waiting.text}`,
    `${en.done.started.title} ${en.done.started.text}`,
    `${en.stopped.interrupted.title} ${en.stopped.interrupted.text}`,
    `${en.stopped.title} ${en.stopped.codes.E_LINK} ${en.stopped.retry.next}`,
  ])
})

test('a problem that did not stop the installation is explained also after the page opens again', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'second', stage: 3, disks, problem: stop('E_COPY', 'retry') }))
  await mock.open()
  await expect(page.locator('.banner.error')).toContainText(en.stopped.codes.E_COPY)
  await page.getByText('Details', { exact: true }).click()
  await expect(page.locator('.technical pre')).toHaveText(/^Code: E_COPY\nstep 1/)
  await mock.show(state({ screen: 'second', stage: 3, disks }))
  await expect(page.locator('.banner.error')).toHaveCount(0)
})

test('an error that belongs to the new view stays after its late answer', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'second', stage: 3, disks: [disks[0]!] }))
  await mock.open()
  mock.hold()
  mock.refuse('E_COPY')
  mock.reply(() => working(3, 'copying', 100))
  await press(page, en.second.button)
  await expect(page.locator('#stage-title')).toHaveText(en.work.title.backup)
  await mock.show(state({ screen: 'second', stage: 3, disks: [disks[0]!], problem: stop('E_COPY', 'retry') }))
  mock.answer()
  await expect(page.locator('main .button.primary')).toBeEnabled()
  await expect(page.locator('.banner.error')).toHaveCount(1)
  await expect(page.locator('.banner.error')).toContainText(en.stopped.codes.E_COPY)
})

test('the help closes when an instruction, a stop or a loss arrives', async ({ page }) => {
  const mock = await mockCompanion(page, working(2, 'flasher', 100))
  await mock.open()
  const dialog = page.getByRole('dialog')
  await press(page, 'Help')
  await mock.show(working(2, 'flasher', 200))
  await expect(dialog).toBeVisible()
  for (const next of [plug(2, 'connect', 'unplug'), plug(2, 'connect', 'replug'), state({ screen: 'stopped', stage: 2, problem: stop('E_LINK', 'retry') })]) {
    await mock.show(next)
    await expect(dialog).toHaveCount(0)
    await expect(page.locator('#stage-title')).toBeFocused()
    await press(page, 'Help')
    await expect(dialog).toBeVisible()
  }
  await mock.drop(4000)
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('alert')).toContainText(en.gone.text)
  await expect(page.locator('#stage-title')).toBeFocused()
})

for (const [code, texts] of [['en', en], ['cs', cs]] as const) {
  test(`a taken over tab and a second tab say where to go on (${code})`, async ({ page, context }) => {
    const mock = await mockCompanion(page, state({ screen: 'backup', stage: 3 }), { lang: code })
    await mock.open()
    const other = await context.newPage()
    const second = await mockCompanion(other, state({ screen: 'backup', stage: 3 }), { lang: code })
    await other.goto(`${new URL(page.url()).origin}/?lang=${code}#code=${'A'.repeat(43)}`)
    await expect(other.locator('#stage-title')).toHaveText(texts.gone.tab.title)
    await expect(other.getByText(texts.gone.tab.text)).toBeVisible()
    await expect(other.locator('main')).not.toContainText('E_TAB', { useInnerText: true })
    await mock.drop(4409)
    await expect(page.locator('#stage-title')).toHaveText(texts.gone.taken.title)
    await expect(page.getByRole('alert')).toContainText(texts.gone.taken.text)
    await other.goto('about:blank')
    await second.open()
    await expect(other.locator('#stage-title')).toHaveText(texts.backup.title)
    await expect(page.locator('#stage-title')).toHaveText(texts.gone.taken.title)
  })
}

test('the steps never cover the card when the page scrolls', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 500 })
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }))
  await mock.open()
  for (const at of [0, 200, 600, 2000]) {
    await page.evaluate((top) => window.scrollTo(0, top), at)
    const steps = await page.locator('.flow').boundingBox()
    const card = await page.locator('.card-step').boundingBox()
    expect(steps!.y + steps!.height, `scrolled to ${at}`).toBeLessThanOrEqual(card!.y)
  }
})

for (const [code, lang] of [['en', en], ['cs', cs]] as const) {
  test(`the way to expert mode says that it can write to a real Echo, ${code}`, async ({ page }) => {
    await page.addInitScript((value) => localStorage.setItem('opendot.language', value), code)
    const asked = page.getByRole('dialog')

    await page.goto('/')
    await press(page, lang.app.expert)
    await expect(asked).toContainText(lang.expert.text)
    await expect(page.locator('.stages')).toHaveCount(0)
    await asked.getByRole('button', { name: lang.expert.cancel }).click()
    await expect(asked).toHaveCount(0)
    await press(page, lang.app.expert)
    await asked.getByRole('button', { name: lang.expert.confirm }).click()
    await expect(page.locator('.stages')).toBeVisible()
  })

  for (const demo of [false, true]) {
    test(`the dialog of the program ${demo ? 'in the demo' : 'outside the demo'}, ${code}`, async ({ page }) => {
      await page.addInitScript((value) => localStorage.setItem('opendot.language', value), code)
      const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }), { demo })
      await mock.open()
      await press(page, lang.app.expert)
      await expect(page.getByRole('dialog')).toContainText(demo ? lang.expert.demo : lang.expert.text)
      expect(goes(mock.actions)).toEqual([])
    })
  }
}

test('expert mode can be left again when the page came from the steps', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }))
  await mock.open()
  mock.reply(() => null)
  await press(page, 'Expert mode')
  await page.getByRole('dialog').getByRole('button', { name: 'Open expert mode' }).click()
  await expect.poll(() => goes(mock.actions)).toEqual([{ go: 'expert' }])
  mock.expert()
  await expect(page.locator('.stages')).toBeVisible()
  await press(page, 'Leave expert mode')
  await expect.poll(() => goes(mock.actions)).toEqual([{ go: 'expert' }, { go: 'home' }])
})

test('expert mode says what helps after a backup that is not certain', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }))
  await mock.open()
  mock.expert({ error: { code: 'E_UNCERTAIN', text: 'It is not certain what boot_a holds.' } })
  const box = page.locator('.error')
  await expect(box.locator('code')).toHaveText('E_UNCERTAIN')
  await expect(box).toContainText('let the Echo start normally once')
  await expect(box).toContainText('a new session folder, with a new backup')
  await expect(box).toContainText('Nothing was written')
  await expect(box).not.toContainText('Do not go on')
})

test('expert mode offers no new try for data that belongs to nothing known', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }))
  await mock.open()
  mock.expert({ error: { code: 'E_UNCERTAIN', text: 'The backup is not certain (unnamed-data, boot_a).' } })
  const box = page.locator('.error')
  await expect(box.locator('code')).toHaveText('E_UNCERTAIN')
  await expect(box).toContainText('This tool cannot install OpenDot on this Echo')
  await expect(box).toContainText('Nothing was written')
  await expect(box).not.toContainText('let the Echo start normally once')
  await expect(box).not.toContainText('new session folder')
})

test('the expert log keeps the reading position during progress and follows new lines', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }))
  await mock.open()
  mock.expert()
  await page.locator('.log summary').click()
  const box = page.locator('.log pre')
  const atBottom = () => box.evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop <= 1)
  const update = async (log: string[], done: number) => {
    mock.expert({ log, busy: { label: 'Reading', done, total: 10, danger: false } })
    await expect(page.locator('.working progress')).toHaveJSProperty('value', done)
  }

  await update([], 1)
  await expect(box).toHaveText('Nothing yet.')
  const lines = Array.from({ length: 300 }, (_, i) => `Line ${100 + i}`)
  await update(lines, 2)
  await expect(box).toHaveText(lines.join('\n'))
  await expect.poll(atBottom).toBe(true)
  await box.evaluate((el) => { el.scrollTop = 100 })
  for (const done of [3, 4, 5]) await update(lines, done)
  expect(await box.evaluate((el) => el.scrollTop)).toBe(100)

  const next = [...lines.slice(1), 'Line 400']
  await update(next, 6)
  await expect(box).toHaveText(next.join('\n'))
  await expect.poll(atBottom).toBe(true)
})

test('a missing release cannot be started', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1, release: { state: 'none', name: null, done: 0, total: 0 } }))
  await mock.open()
  for (const box of await page.getByRole('checkbox').all()) await box.check()
  await expect(page.getByText(en.check.release.none)).toBeVisible()
  await expect(page.getByRole('button', { name: 'Continue' })).toBeDisabled()
  await expect(page.getByText(/more point/)).toHaveCount(0)
  const notice = await page.getByText(en.check.release.none).boundingBox()
  const points = await page.locator('.points').boundingBox()
  expect(notice!.y).toBeLessThan(points!.y)
})

test('a failed download can be tried again', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1, release: { state: 'refused', name: null, done: 0, total: 0 } }))
  await mock.open()
  await expect(page.getByText('OpenDot could not be downloaded or verified')).toBeVisible()
  await press(page, 'Try again')
  await expect.poll(() => goes(mock.actions)).toEqual([{ go: 'retry' }])
  await expect(page.getByRole('button', { name: 'Continue' })).toBeDisabled()
})

test('the screens work with the keyboard and the demo pill restarts', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }), { demo: true })
  await mock.open()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('link', { name: 'Skip to the content' })).toBeFocused()
  for (const name of [`${cs.language.short}, ${cs.language.name}`, 'EN, English', 'Expert mode', 'Help']) {
    await page.keyboard.press('Tab')
    await expect(page.locator(':focus')).toHaveAccessibleName(name)
  }
  for (const box of await page.getByRole('checkbox').all()) {
    await page.keyboard.press('Tab')
    await expect(box).toBeFocused()
    await page.keyboard.press('Space')
  }
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Continue' })).toBeFocused()

  await page.getByText('Demo · simulated Echo').click()
  await page.getByLabel('What goes wrong').selectOption('cable')
  await page.getByLabel('Speed').selectOption('10')
  await press(page, 'Start again')
  await expect.poll(() => mock.actions.at(-1)).toEqual({ type: 'demo', play: { do: 'restart', scenario: 'ready', fault: 'cable', speed: 10 } })
})

test('expert mode is asked for and then shows the present view', async ({ page }) => {
  const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }))
  await mock.open()
  await press(page, 'Expert mode')
  await expect(page.getByRole('dialog')).toContainText('every single step')
  await press(page, 'Stay here')
  expect(mock.actions).toEqual([])
})

test('the page without the program offers expert mode only', async ({ page }) => {
  await page.goto('/?lang=cs')
  await expect(page.locator('#stage-title')).toHaveText(cs.web.none.title)
  await expect(page.locator('html')).toHaveAttribute('lang', 'cs')
  expect(await primaries(page)).toBe(0)
  expect(await fits(page)).toBe(true)
  await expect(page.locator('main button')).toHaveCount(0)
  expect((await page.request.get('/favicon.svg')).status()).toBe(200)
  await page.locator('header').getByRole('button', { name: cs.app.expert, exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: cs.expert.confirm }).click()
  await expect(page.locator('html')).toHaveAttribute('lang', 'en')
  await expect(page.locator('#stage-title')).toHaveText('Check hardware and safety')
  await press(page, 'Leave expert mode')
  await expect(page.locator('#stage-title')).toHaveText(cs.web.none.title)
})

const differs = (over: Partial<Parameters<typeof state>[0]> = {}) => state({ screen: 'stopped', stage: 3, problem: stop('E_DEVICE', 'help', ['misc', 'aa:bb:cc:dd:ee:ff']), ...over })
const opened = (page: Page): Promise<string[][]> => page.evaluate(() => (window as unknown as { opened: string[][] }).opened)
const catchOpen = (page: Page): Promise<unknown> =>
  page.addInitScript(() => {
    const calls: string[][] = []
    Object.assign(window, {
      opened: calls,
      open: (...given: string[]) => {
        calls.push(given)
        return null
      },
    })
  })

for (const [code, texts] of [
  ['en', en],
  ['cs', cs],
] as const) {
  test(`an unsupported Echo can be reported in ${code}`, async ({ page, context }) => {
    await page.setViewportSize({ width: 360, height: 800 })
    await context.grantPermissions(['clipboard-read', 'clipboard-write'])
    await catchOpen(page)
    const mock = await mockCompanion(page, differs())
    await mock.open()
    if (code === 'cs') await press(page, `${cs.language.short}, ${cs.language.name}`)
    const report = page.locator('details.compat')
    await expect(report.locator('summary')).toHaveText(texts.compat.summary)
    await expect(report).not.toHaveAttribute('open')
    await expect(report.locator('pre')).toBeHidden()
    await report.locator('summary').click()
    await expect(report.locator('pre')).toContainText('- Release: 1.0\n')
    await expect(report.locator('pre')).toContainText('- misc\n- other')
    await expect(report.locator('pre')).not.toContainText('aa:bb')
    await expect(report.getByText(texts.compat.public)).toBeVisible()
    await expect(report.getByText(texts.compat.demo)).toHaveCount(0)
    expect(await primaries(page)).toBe(1)
    expect(await fits(page)).toBe(true)
    await press(page, texts.compat.copy)
    await expect(report.getByText(texts.compat.copied)).toBeVisible()
    const text = await report.locator('pre').textContent()
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(text)
    expect(await opened(page)).toEqual([])
    await press(page, texts.compat.open)
    const calls = await opened(page)
    expect(calls).toHaveLength(1)
    expect(calls[0]?.slice(1)).toEqual(['_blank', 'noopener,noreferrer'])
    expect(new URL(calls[0]?.[0] ?? '').searchParams.get('body')).toBe(text)
    expect(mock.actions.filter((action) => action.type === 'simple')).toEqual([])
  })
}

test('the report of an unsupported Echo is offered only when nothing was written', async ({ page }) => {
  const mock = await mockCompanion(page, differs())
  await mock.open()
  const report = page.locator('details.compat')
  await expect(report).toHaveCount(1)
  for (const [over, title] of [
    [{ untouched: false }, en.stopped.title],
    [{ recovery: true }, en.stopped.title],
    [{ problem: stop('E_DEVICE', 'help') }, en.stopped.title],
  ] as const) {
    await mock.show(differs(over))
    await expect(report).toHaveCount(0)
    await expect(page.locator('#stage-title')).toHaveText(title)
    await mock.show(differs())
    await expect(report).toHaveCount(1)
  }
})

test('the report of a simulated Echo cannot be opened on GitHub', async ({ page }) => {
  await catchOpen(page)
  const mock = await mockCompanion(page, differs(), { demo: true })
  await mock.open()
  const report = page.locator('details.compat')
  await report.locator('summary').click()
  await expect(report.locator('pre')).toContainText('- misc')
  await expect(report.getByText(en.compat.demo)).toBeVisible()
  await expect(report.getByRole('button', { name: en.compat.copy })).toBeVisible()
  await expect(report.getByRole('button', { name: en.compat.open })).toHaveCount(0)
  await expect(report.getByText(en.compat.public)).toHaveCount(0)
})

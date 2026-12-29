import { expect, test } from '@playwright/test'
import { enter, walk } from './flow'
import { expert, newRig, nonceOf, prepare, watch } from './harness'

test.setTimeout(240000)

test('a wrong report is refused and the right one is accepted', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  await enter(page)
  for (const box of await page.getByRole('checkbox').all()) await box.check()
  await page.getByRole('button', { name: 'Continue' }).click()
  const answer = page.getByLabel('Answer from the Echo')
  await expect(answer).toBeVisible()
  const nonce = await nonceOf(page)
  const wrong = rig.bench.report('0123456789abcdef')
  expect(wrong).not.toContain(nonce)
  const cut = page.getByRole('checkbox', { name: /cut the power/i })
  for (const text of [wrong, 'garbage that is not a report']) {
    await answer.fill(text)
    if ((await cut.count()) > 0) await cut.check()
    await page.getByRole('button', { name: 'Check the answer' }).click()
    await expect(page.locator('.error')).toBeVisible()
    await expect(page.locator('.error code')).toHaveText(/^E_/)
    await expect(page.locator('#stage-title')).toHaveText('Report from the running Echo')
  }
  await walk(page, rig, { until: (heading) => heading === 'Connect to the Echo' })
  await expect(page.locator('#stage-title')).toHaveText('Connect to the Echo')
})

test('the install is locked until the backup is done', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  await enter(page)
  await walk(page, rig, { until: (heading) => heading === 'Backup of the whole flash' })
  const marks = await page.locator('.stages li').evaluateAll((nodes) => nodes.map((node) => [node.textContent ?? '', node.getAttribute('data-mark')]))
  for (const [text, mark] of marks) {
    if (/^\s*[456]/.test(text as string)) expect(mark).toBe('later')
  }
  for (const name of ['Check the release', 'Check and save the keys', 'Run this step', 'Run the dry run']) {
    await expect(page.getByRole('button', { name })).toHaveCount(0)
  }
  await expect(page.getByLabel('Choose the release folder')).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Open the way back/ })).toHaveCount(0)
  await expect(page.locator('nav')).toContainText('not available yet')
})

test('stage 1 works with the keyboard alone', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  await page.goto('/')
  await expert(page)
  await page.reload()
  await page.keyboard.press('Tab')
  const first = await page.evaluate(() => document.activeElement?.textContent ?? '')
  expect(first.toLowerCase()).toContain('skip')
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Help and recovery' })).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Choose a folder for this session' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page.locator('#stage-title')).toHaveText('Confirm that everything is ready')
  await expect.poll(() => page.evaluate(() => document.activeElement?.id)).toBe('stage-title')
  const boxes = await page.getByRole('checkbox').count()
  for (let i = 0; i < boxes; i++) {
    await page.keyboard.press('Tab')
    await expect(page.getByRole('checkbox').nth(i)).toBeFocused()
    await page.keyboard.press('Space')
    await expect(page.getByRole('checkbox').nth(i)).toBeChecked()
  }
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Continue' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page.locator('#stage-title')).not.toHaveText('Confirm that everything is ready')
  await expect.poll(() => page.evaluate(() => document.activeElement?.id)).toBe('stage-title')
})

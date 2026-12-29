import { expect, test } from '@playwright/test'
import { expert, newRig, prepare, snap, watch } from './harness'

test.setTimeout(120000)

const firefox = 'Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0'
const phone = 'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36'

test.describe('without browser features', () => {
  test.use({ userAgent: firefox })
  test('the page explains what is missing and offers the companion program', async ({ page }) => {
    const rig = newRig()
    watch(page, rig)
    await prepare(page, rig, { noUsb: true, noSerial: true, noBluetooth: true, noPicker: true })
    await page.goto('/')
    await expert(page)
    await expect(page.getByRole('button', { name: 'Choose a folder for this session' })).toHaveCount(0)
    await expect(page.getByText('tools/opendot-flasher/install.sh').first()).toBeVisible()
    await expect(page.getByRole('button', { name: /^Copy/ }).first()).toBeVisible()
    await snap(page, 'capability-firefox')
    expect(rig.requests).toEqual([])
    expect(rig.consoleErrors).toEqual([])
  })
})

test.describe('on a phone', () => {
  test.use({ userAgent: phone })
  test('a warning is shown', async ({ page }) => {
    const rig = newRig()
    watch(page, rig)
    await prepare(page, rig)
    await page.goto('/')
    await expert(page)
    await expect(page.getByText(/phone|mobile|computer/i).first()).toBeVisible()
    await snap(page, 'capability-phone')
  })
})

test('the companion build tells that the program cannot be reached', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  const code = 'A'.repeat(43)
  await page.goto(`http://127.0.0.1:${Number(process.env.OPENDOT_TEST_PORT ?? 4173) + 1}/#code=${code}`)
  await expert(page)
  await expect(page.getByText(/companion program could not be reached/i)).toBeVisible({ timeout: 30000 })
  await snap(page, 'capability-companion')
})

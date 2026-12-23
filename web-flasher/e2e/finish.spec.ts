import { expect, test } from '@playwright/test'
import { enter, walk } from './flow'
import { cspViolations, newRig, prepare, watch } from './harness'

test.setTimeout(420000)

const end = (heading: string): boolean => heading === 'Wi-Fi and Home Assistant'

test('Wi-Fi details are sent, the password is cleared, and a failure is shown', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  await enter(page)
  await walk(page, rig, { until: end })
  const ssid = 'testnet-' + Math.random().toString(36).slice(2, 8)
  const password = 'pw-' + Math.random().toString(36).slice(2, 12)
  await page.getByLabel('Wi-Fi name').fill(ssid)
  await page.getByLabel('Wi-Fi password').fill(password)
  await page.getByRole('button', { name: 'Send the Wi-Fi details' }).click()
  await expect(page.getByText('The Echo joined the Wi-Fi.')).toBeVisible({ timeout: 20000 })
  const sent = rig.wifi.sent.join('\n')
  expect(sent).toContain(ssid)
  expect(sent).toContain(password)
  await expect(page.getByLabel('Wi-Fi password')).toHaveValue('')
  expect(await page.content()).not.toContain(password)

  rig.wifi.fail = true
  await page.getByLabel('Wi-Fi password').fill('another-' + password)
  await page.getByRole('button', { name: 'Send the Wi-Fi details' }).click()
  await expect(page.locator('.error code')).toHaveText('E_WIFI', { timeout: 20000 })
  await expect(page.getByLabel('Wi-Fi password')).toHaveValue('')

  expect(rig.requests).toEqual([])
  expect(await cspViolations(page)).toEqual([])
  expect(rig.consoleErrors).toEqual([])
})

test('the encryption key is hidden, shown, copied and removed', async ({ page, context }) => {
  const rig = newRig()
  watch(page, rig)
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  await prepare(page, rig)
  await enter(page)
  await walk(page, rig, { until: end })
  await expect(page.locator('pre.secret')).toHaveCount(0)
  await expect(page.getByText('The key is hidden.')).toBeVisible()
  await page.getByRole('button', { name: 'Show the encryption key' }).click()
  const secret = page.locator('pre.secret')
  await expect(secret).toBeVisible()
  const key = (await secret.innerText()).trim()
  expect(key).toMatch(/^[A-Za-z0-9+/]{43}=$/)
  await page.getByRole('button', { name: 'Copy the key' }).click()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(key)
  await page.getByRole('button', { name: 'Hide the key' }).click()
  await expect(page.locator('pre.secret')).toHaveCount(0)
  expect(await page.content()).not.toContain(key)

  await page.getByRole('button', { name: 'Show the encryption key' }).click()
  await expect(page.locator('pre.secret')).toBeVisible()
  await page.evaluate(() => window.dispatchEvent(new Event('pagehide')))
  await expect(page.locator('pre.secret')).toHaveCount(0)
  expect(await page.content()).not.toContain(key)
  expect(await cspViolations(page)).toEqual([])
})

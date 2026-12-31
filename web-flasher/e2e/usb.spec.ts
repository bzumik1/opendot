import { expect, test } from '@playwright/test'
import { plugged } from './usb'

test('a page goes from the factory loader over the RAM loader to the installer system', async ({ page }) => {
  const { echo, asking, offered, pick } = await plugged(page, { window: 5000, boot: 100 })
  const log = page.locator('#log')
  const allow = async (stage: string, vendorId: number, productId: number): Promise<void> => {
    await expect(log).toContainText(`waiting for ${stage}`)
    await page.getByRole('button', { name: 'Allow the Echo' }).click()
    await expect.poll(asking).toBe(true)
    if (stage === 'bl2') echo.plug()
    await expect.poll(offered).toEqual([{ usbVendorId: vendorId, usbProductId: productId }])
    expect(await pick()).toBe(true)
  }
  try {
    await page.goto('/usb/index.html')
    await allow('bl2', 0x0e8d, 0x2000)
    await expect(log).toContainText('bl2 confirmed')
    await allow('loader', 0x1209, 1)
    await expect(log).toContainText('loader empty')
    await expect(log).toContainText('boot confirmed')
    await allow('installer', 0x1209, 2)
    await expect(log).toContainText('installer none false', { timeout: 60000 })
    expect(echo.seen()).toEqual([
      'plugged', 'bl2', 'bl2 started the loader', 'loader', 'loader HELLO', 'loader LOAD', 'loader CHECK', 'loader BOOT',
      'loader started the installer', 'installer', 'installer hello',
    ])
  } finally {
    await echo.dispose()
  }
})

import { join } from 'node:path'
import { expect, test, type Page } from '@playwright/test'
import { contrast, structure } from './checks'
import { enter, walk } from './flow'
import { cspViolations, newRig, prepare, shoot, watch, type Rig } from './harness'

test.setTimeout(420000)

const both = 'Write U-Boot, both copies'

const setup = async (page: Page): Promise<Rig> => {
  const rig = newRig()
  rig.bench.pair = true
  watch(page, rig)
  await prepare(page, rig)
  await enter(page)
  return rig
}

test('a stamped pair is chosen, written in one step after a torn write, and checked at the end', async ({ page }) => {
  const rig = await setup(page)
  await walk(page, rig, { until: (heading) => heading === 'Choose the release' })
  const single = page.getByRole('radio', { name: /^One file/ })
  await expect(single).toBeChecked()
  await expect(page.getByLabel('Choose the U-Boot file', { exact: true })).toBeVisible()
  await single.press('ArrowDown')
  await expect(page.getByRole('radio', { name: /^A stamped pair/ })).toBeChecked()
  await expect(page.getByLabel('Choose the U-Boot file', { exact: true })).toHaveCount(0)
  expect(await structure(page)).toEqual([])
  const overflow: string[] = []
  await shoot(page, '90-choose-a-pair', overflow)
  expect(overflow).toEqual([])
  expect(await contrast(page)).toEqual([])

  const [a, b] = rig.bench.uboots()
  rig.bench.uboots = () => [a!, { ...b!, path: join(rig.bench.base, 'uboot_a.fit') }]
  let refused = false
  const trace: string[] = []
  let guided = false
  let armed = false
  await walk(page, rig, {
    trace,
    until: (heading) => heading === 'Wi-Fi and Home Assistant',
    onHeading: async (heading) => {
      if (!refused && heading === 'Choose the release' && (await page.locator('.error code').count()) > 0) {
        await expect(page.locator('.error')).toContainText('copy B does not have the SHA-256')
        refused = true
        rig.bench.uboots = () => [a!, b!]
      }
      if ((await page.getByText('A write to U-Boot was interrupted').count()) > 0) {
        guided = true
        rig.bench.faults({})
      }
      if (heading === both && !armed) {
        armed = true
        await expect(page.getByText('only that connection can repair')).toBeVisible()
        await shoot(page, '91-write-a-pair', overflow)
        rig.bench.faults({ tear: { volume: 'uboot_b' } })
      }
    },
  })
  expect([refused, armed, guided]).toEqual([true, true, true])
  expect(trace).toContain('Check both copies of U-Boot')
  expect(trace).not.toContain('Write U-Boot, second copy')
  expect(overflow).toEqual([])
  await expect(page.getByText('VERIFIED PAIR').first()).toBeVisible()
  expect(rig.requests).toEqual([])
  expect(await cspViolations(page)).toEqual([])
  expect(rig.consoleErrors).toEqual([])
})

test('the way back begins with the torn copy of a pair and every line is counted', async ({ page }) => {
  const rig = await setup(page)
  let armed = false
  await walk(page, rig, {
    until: (heading) => armed && heading === both,
    onHeading: async (heading) => {
      if (heading === both) {
        armed = true
        rig.bench.faults({ tear: { volume: 'uboot_b' } })
      }
    },
  })
  await expect(page.getByText('A write to U-Boot was interrupted')).toBeVisible()
  rig.bench.faults({})
  await page.getByRole('button', { name: /Open the way back/ }).click()
  await walk(page, rig, { until: (heading) => heading === 'The old software runs again' })
  const list = page.locator('[data-state]')
  expect(await list.evaluateAll((nodes) => nodes.every((node) => node.getAttribute('data-state') === 'done'))).toBe(true)
  await expect(list.nth(1)).toContainText('uboot_b')
  await expect(list.nth(2)).toContainText('uboot_a')
  expect(rig.consoleErrors).toEqual([])
})

import { expect, test, type Page } from '@playwright/test'
import { enter, walk } from './flow'
import { newRig, prepare, watch, type Rig } from './harness'

test.setTimeout(420000)

const finish = 'Wi-Fi and Home Assistant'
const attach = 'Open the flash and compare it with the backup'

const setup = async (page: Page): Promise<Rig> => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  await enter(page)
  return rig
}

const errors = async (page: Page, seen: string[]): Promise<void> => {
  for (const code of await page.locator('.error code').allInnerTexts()) if (!seen.includes(code)) seen.push(code)
}

test('flipped bits in transit are caught and the install still finishes', async ({ page }) => {
  const rig = await setup(page)
  const seen: string[] = []
  let armed = false
  await walk(page, rig, {
    until: (heading) => heading === finish,
    onHeading: async (heading) => {
      await errors(page, seen)
      if (heading === attach && !armed) {
        armed = true
        const base = rig.bench.sent
        rig.bench.corrupt = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].map((n) => ({ at: base + 1000 + n * 9000, inbound: false }))
      }
    },
  })
  expect(rig.bench.flipped).toBeGreaterThan(10)
  expect(rig.consoleErrors).toEqual([])
})

test('a dropped cable is shown and the step is repeated', async ({ page }) => {
  const rig = await setup(page)
  const seen: string[] = []
  let armed = false
  await walk(page, rig, {
    until: (heading) => heading === finish,
    onHeading: async (heading) => {
      await errors(page, seen)
      if (heading === attach && !armed) {
        armed = true
        rig.bench.dropAfter = rig.bench.sent + 400000
      }
    },
  })
  expect(seen).toContain('E_LINK')
  expect(rig.consoleErrors).toEqual([])
})

test('a flipped bit in the readback is shown and recovered', async ({ page }) => {
  const rig = await setup(page)
  const seen: string[] = []
  let armed = false
  await walk(page, rig, {
    until: (heading) => heading === finish,
    onHeading: async (heading) => {
      await errors(page, seen)
      if (heading === attach && !armed) {
        armed = true
        rig.bench.faults({ flip: 'boot_b' })
      }
    },
  })
  expect(seen.length).toBeGreaterThan(0)
  expect(rig.consoleErrors).toEqual([])
})

test('a torn uboot_b write shows the guidance and recovers', async ({ page }) => {
  const rig = await setup(page)
  const seen: string[] = []
  let armed = false
  let guided = false
  let held = false
  await walk(page, rig, {
    until: (heading) => heading === finish,
    onHeading: async (heading) => {
      await errors(page, seen)
      if ((await page.getByText('A write to U-Boot was interrupted').count()) > 0) {
        guided = true
        rig.bench.faults({})
      }
      if ((await page.getByText('A write to the Echo has begun and is not checked yet').count()) > 0) held = true
      if (heading === 'Write U-Boot, second copy' && !armed) {
        armed = true
        rig.bench.faults({ tear: { volume: 'uboot_b' } })
      }
    },
  })
  expect(armed).toBe(true)
  expect(guided).toBe(true)
  expect(held).toBe(true)
  expect(rig.consoleErrors).toEqual([])
})

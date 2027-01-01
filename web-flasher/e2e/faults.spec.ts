import { expect, test, type Page } from '@playwright/test'
import type { Strike } from '../testkit/device'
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

const damaged: Strike[] = [
  ...[1, 400, 800, 1200, 1600, 2000].map((nth) => ({ kind: 'data', nth })),
  { kind: 'hello', nth: 2 },
  { kind: 'rm', nth: 1 },
  { kind: 'stat', nth: 1 },
  { kind: 'put', nth: 2 },
  { kind: 'get', nth: 1 },
  { kind: 'reap', nth: 1 },
]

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
        rig.bench.strike(damaged)
      }
    },
  })
  expect(rig.bench.waiting()).toEqual([])
  expect(rig.bench.flipped).toBe(damaged.length)
  expect(seen).toEqual([])
  expect(rig.consoleErrors).toEqual([])
})

const unanswered = [
  { name: 'whose words are damaged', place: 'last', code: 'E_LINE' },
  { name: 'that the Echo cannot run at all', place: 'first', code: 'E_NOJOB' },
] as const

for (const { name, place, code } of unanswered) {
  test(`a command to start a write ${name} waits for the person`, async ({ page }) => {
    const rig = await setup(page)
    let armed = false
    await walk(page, rig, {
      until: () => rig.bench.flipped === 1,
      onHeading: async (heading) => {
        if (heading === attach && !armed) {
          armed = true
          rig.bench.strike([{ kind: 'flash write', nth: 1, place }])
        }
      },
    })
    await expect(page.locator('.error code')).toHaveText(code)
    await expect(page.getByText('A write to the Echo has begun and is not checked yet')).toBeVisible()
    await page.waitForTimeout(3000)
    expect(rig.bench.struck('flash write')).toBe(1)
    expect(rig.bench.volume('system_b').equals(rig.bench.original('system_b'))).toBe(true)
    expect(rig.bench.torn('system_b')).toBe(false)
    for (const box of await page.locator('.gate').getByRole('checkbox').all()) await box.check()
    await page.getByRole('button', { name: 'Run this step', exact: true }).click()
    await walk(page, rig, { until: (heading) => heading === finish })
    expect(rig.bench.volume('system_b').equals(rig.bench.original('system_b'))).toBe(false)
    expect(rig.consoleErrors).toEqual([])
  })
}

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

import { rmSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import { enter, walk } from './flow'
import { cspViolations, newRig, prepare, watch } from './harness'

test.setTimeout(420000)

test('the way back runs through the interface', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  await enter(page)
  await walk(page, rig, { until: (heading) => heading === 'Cold start into slot A' })
  await page.getByRole('button', { name: /Open the way back/ }).click()
  await expect(page.locator('#stage-title')).toHaveText(/go back|way back/i)
  await expect(page.getByLabel('Type GO BACK to start')).toBeVisible()
  await expect(page.locator('[data-state]').first()).toBeVisible()
  const heading = await walk(page, rig, { until: (h) => h === 'The old software runs again' })
  expect(heading).toBe('The old software runs again')
  const states = await page.locator('[data-state]').evaluateAll((nodes) => nodes.map((node) => node.getAttribute('data-state')))
  expect(states.length).toBeGreaterThan(0)
  expect(states.every((state) => state === 'done')).toBe(true)
  expect(rig.requests).toEqual([])
  expect(await cspViolations(page)).toEqual([])
  expect(rig.consoleErrors).toEqual([])
})

test('settings that cannot be brought back are named at the end of the way back', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  await enter(page)
  await walk(page, rig, { until: (heading) => heading === 'Cold start into slot A' })
  rmSync(join(rig.bench.base, 'userdata/opendot.before.tar'))
  await page.getByRole('button', { name: /Open the way back/ }).click()
  await walk(page, rig, { until: (heading) => heading === 'The old software runs again' })
  await expect(page.getByText('were not brought back')).toBeVisible()
  await expect(page.getByText('The Echo is back to the state of your backup')).toHaveCount(0)
  await expect(page.locator('[data-state="todo"]')).toHaveCount(1)
  expect(rig.consoleErrors).toEqual([])
})

import { expect, test } from '@playwright/test'
import { contrast, focusOnTitle, structure } from './checks'
import { walk } from './flow'
import { cspViolations, expert, newRig, prepare, shoot, snap, watch } from './harness'

test.setTimeout(420000)

test('a full install through the interface, with the stages, the checks and the pictures', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig)
  await page.goto('/')
  await expert(page)
  await shoot(page, '01-start')
  await page.getByRole('button', { name: 'Choose a folder for this session' }).click()
  await expect(page.getByRole('heading', { level: 2, name: 'Confirm that everything is ready' })).toBeVisible()

  const seen = new Set<string>()
  const problems: string[] = []
  const overflow: string[] = []
  const stages = new Map<string, string>()
  let danger = false
  let count = 1
  await walk(page, rig, {
    until: (heading) => heading === 'Wi-Fi and Home Assistant',
    onDanger: async () => {
      danger = true
      await expect(page.getByText('Do not disconnect USB or power')).toBeVisible()
      await expect(page.locator('.danger progress')).toBeVisible()
      await shoot(page, `00-danger`, overflow)
    },
    onHeading: async (heading) => {
      problems.push(...(await structure(page)).map((line) => `${heading}: ${line}`))
      const current = await page.locator('.stages li[data-mark="current"]').innerText()
      stages.set(heading, current.replace(/\s+/g, ' ').trim())
      if (seen.has(heading)) return
      seen.add(heading)
      count += 1
      await shoot(page, `${String(count).padStart(2, '0')}-${heading.toLowerCase().replace(/[^a-z0-9]+/g, '-').slice(0, 40)}`, overflow)
    },
  })
  expect(danger, 'the write banner was shown').toBe(true)
  expect(problems).toEqual([])
  expect(overflow).toEqual([])
  expect(await contrast(page)).toEqual([])
  await page.emulateMedia({ colorScheme: 'dark' })
  expect(await contrast(page)).toEqual([])
  await page.emulateMedia({ colorScheme: 'light' })

  expect(stages.get('Confirm that everything is ready')).toContain('Check hardware and safety')
  expect(stages.get('Connect to the Echo')).toContain('Connect')
  expect(stages.get('Backup of the whole flash')).toContain('Backup')
  expect(stages.get('Choose the release')).toContain('Release')
  expect(stages.get('Keys for this Echo')).toContain('Keys')
  expect(stages.get('Open the flash and compare it with the backup')).toContain('Install')

  await focusOnTitle(page)
  await expect(page.locator('.stages li[data-mark="current"]')).toContainText('Wi-Fi and Home Assistant')
  await expect(page.getByText('VERIFIED').first()).toBeVisible()
  await snap(page, 'finish-end')

  expect(rig.requests).toEqual([])
  expect(await cspViolations(page)).toEqual([])
  expect(rig.consoleErrors).toEqual([])
})

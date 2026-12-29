import { expect, test, type Page } from '@playwright/test'
import { mkdirSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { walk } from './flow'
import { expert, newRig, prepare, watch, type Rig } from './harness'

test.setTimeout(420000)

const collect = (page: Page, rig: Rig): { all: () => Promise<string[]> } => {
  const dir = join(rig.scratch, 'downloads')
  mkdirSync(dir, { recursive: true })
  let pending: Promise<unknown> = Promise.resolve()
  page.on('download', (download) => {
    const name = download.suggestedFilename()
    pending = pending.then(() => download.saveAs(join(dir, name)))
  })
  return {
    all: async () => {
      await page.waitForTimeout(500)
      await pending
      return readdirSync(dir).map((name) => join(dir, name))
    },
  }
}

test('without folder access the files are chosen again, and a lost page can still go back', async ({ page }) => {
  const rig = newRig()
  watch(page, rig)
  await prepare(page, rig, { noPicker: true })
  const downloads = collect(page, rig)
  await page.goto('/')
  await expert(page)
  await page.getByRole('button', { name: 'Use downloads' }).click()
  const seen: string[] = []
  const again = async (): Promise<void> => {
    for (const code of await page.locator('.error code').allInnerTexts()) seen.push(code)
    const pick = page.getByLabel('Choose the downloaded files')
    if ((await pick.count()) === 0) return
    await expect(async () => {
      if ((await pick.count()) > 0) await pick.setInputFiles(await downloads.all())
      await expect(pick).toHaveCount(0, { timeout: 3000 })
    }).toPass({ timeout: 60000 })
  }
  await walk(page, rig, { until: (heading) => heading === 'Cold start into slot A', onHeading: again })
  expect(seen).toContain('E_CONFIRM')
  await page.getByRole('button', { name: 'Save the session file now' }).click()
  await expect(page.getByLabel('Choose the downloaded files')).toBeVisible()
  const files = await downloads.all()
  await page.evaluate(() => new Promise((resolve) => {
    const request = indexedDB.deleteDatabase('opendot-journal')
    request.onsuccess = resolve
  }))
  await page.goto('about:blank')
  await page.goto('/')
  await expert(page)
  await page.getByLabel(/earlier session/i).setInputFiles(files)
  await page.getByRole('button', { name: 'Use downloads' }).click()
  await expect(page.locator('#stage-title')).toHaveText('Cold start into slot A')
  await page.getByRole('button', { name: /Open the way back/ }).click()
  await walk(page, rig, { until: (heading) => heading === 'The old software runs again', onHeading: again })
  expect(rig.requests).toEqual([])
  expect(rig.consoleErrors).toEqual([])
})

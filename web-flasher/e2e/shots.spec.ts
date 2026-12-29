import { expect, test } from '@playwright/test'
import { mkdirSync } from 'node:fs'
import { join } from 'node:path'
import type { Simple } from '../src/core/backend'
import { disks, mockCompanion, plug, state, working } from './mock'

const folder = process.env.OPENDOT_SHOTS_DIR
const sizes = [
  { width: 1280, height: 800 },
  { width: 360, height: 780 },
]

const screens: Record<string, Simple> = {
  '01-check': state({ screen: 'check', stage: 1 }),
  '02-check-loading': state({ screen: 'check', stage: 1, release: { state: 'loading', name: '1.0', done: 40, total: 100 } }),
  '03-check-none': state({ screen: 'check', stage: 1, release: { state: 'none', name: null, done: 0, total: 0 } }),
  '04-plug-unplug': plug(2, 'connect', 'unplug'),
  '05-plug-wait': plug(2, 'connect', 'wait', 7),
  '06-plug-replug': plug(2, 'connect', 'replug'),
  '07-plug-found': plug(2, 'connect', 'found'),
  '08-working-connect': working(2, 'flasher', 350),
  '09-backup': state({ screen: 'backup', stage: 3 }),
  '10-working-backup': working(3, 'reading', 420),
  '11-second': state({ screen: 'second', stage: 3, disks }),
  '12-second-none': state({ screen: 'second', stage: 3 }),
  '13-install': state({ screen: 'install', stage: 4, copied: 'done' }),
  '14-plug-backed-up': plug(4, 'backed-up', 'unplug'),
  '15-working-writing': working(4, 'system', 560, true, { canRestore: true }),
  '16-plug-checked': plug(4, 'checked', 'unplug', 0, { canRestore: true }),
  '17-plug-start': plug(4, 'start', 'unplug', 0, { canRestore: true }),
  '18-working-starting': working(4, 'starting', 930, false, { canRestore: true }),
  '19-done': state({ screen: 'done', stage: 4, canRestore: true, result: { started: true, reserve: 'checked', name: 'opendot-1a2b3c' } }),
  '20-done-unverified': state({ screen: 'done', stage: 4, canRestore: true, result: { started: false, reserve: 'unknown', name: 'opendot-1a2b3c' } }),
  '21-restore': state({ screen: 'restore', stage: 4, canRestore: true }),
  '22-restored': state({ screen: 'restored', stage: 4 }),
  '31-restoring': working(4, 'verify', 700, false, { canRestore: true, restoring: true }),
  '32-restore-stopped': state({ screen: 'stopped', stage: 4, canRestore: true, restoring: true, problem: { code: 'E_LINK', kind: 'plug', checks: [], interrupted: false } }),
  '23-stopped': state({ screen: 'stopped', stage: 3, resumed: true, problem: { code: 'E_LINK', kind: 'retry', checks: [], interrupted: false } }),
  '26-stopped-address': state({ screen: 'stopped', stage: 4, canRestore: true, problem: { code: 'E_ADDRESS', kind: 'help', checks: [], interrupted: false } }),
  '27-stopped-return': state({ screen: 'stopped', stage: 4, canRestore: true, problem: { code: 'E_RETURN', kind: 'help', checks: [], interrupted: false } }),
  '24-stopped-differs': state({ screen: 'stopped', stage: 3, problem: { code: 'E_DEVICE', kind: 'help', checks: ['misc'], interrupted: false } }),
  '33-working-way-back': working(4, 'way-back', 300),
  '34-stopped-interrupted': state({ screen: 'stopped', stage: 4, canRestore: true, problem: { code: 'E_POWER', kind: 'plug', checks: [], interrupted: true } }),
  '40-stopped-silent': state({ screen: 'stopped', stage: 4, canRestore: true, problem: { code: 'E_POWER', kind: 'plug', checks: [], interrupted: true } }),
  '41-restore-recovery': state({ screen: 'restore', stage: 4, canRestore: true, recovery: true }),
  '42-second-problem': state({ screen: 'second', stage: 3, disks, problem: { code: 'E_COPY', kind: 'retry', checks: [], interrupted: false } }),
  '35-done-waiting': state({ screen: 'done', stage: 4, canRestore: true, result: { started: true, reserve: 'waiting', name: 'opendot-1a2b3c' } }),
  '36-second-lost': state({ screen: 'second', stage: 3, copied: 'lost', disks }),
}

test.skip(!folder, 'OPENDOT_SHOTS_DIR is not set')

for (const lang of ['cs', 'en']) {
  for (const size of sizes) {
    test(`pictures ${lang} ${size.width}`, async ({ page }) => {
      mkdirSync(folder as string, { recursive: true })
      await page.setViewportSize(size)
      await page.emulateMedia({ reducedMotion: 'reduce' })
      const save = async (name: string): Promise<void> => {
        await page.screenshot({ path: join(folder as string, `${name}-${lang}-${size.width}.png`), fullPage: true })
      }
      await page.goto(`/?lang=${lang}`)
      await expect(page.locator('#stage-title')).toBeVisible()
      await save('00-no-program')
      const mock = await mockCompanion(page, state({ screen: 'check', stage: 1 }), { demo: true, lang })
      await mock.open()
      for (const [name, simple] of Object.entries(screens)) {
        await mock.show({ ...simple })
        await expect(page.locator('#stage-title')).toBeVisible()
        await page.waitForTimeout(100)
        await save(name)
        if (name === '24-stopped-differs') {
          await page.locator('main .button.primary').click()
          await expect(page.getByRole('dialog')).toBeVisible()
          await page.screenshot({ path: join(folder as string, `28-help-other-${lang}-${size.width}.png`) })
          await page.keyboard.press('Escape')
        }
        if (name === '01-check') {
          await page.getByRole('checkbox').first().check()
          await page.getByRole('checkbox').nth(1).focus()
          await save('29-check-ticked')
        }
        if (name === '11-second') {
          await page.getByRole('radio').first().check()
          await save('30-second-picked')
        }
        if (name === '13-install') {
          await page.locator('main input[type=text]').fill('')
          await page.locator('main input[type=password]').fill('')
          await page.locator('main form .button.primary').click()
          await page.evaluate(() => window.scrollTo(0, 0))
          await save('13-install-errors')
          await page.locator('main input[type=text]').fill('home')
          await page.locator('main input[type=password]').fill('a long password')
          await page.locator('main form .button.primary').click()
          await expect(page.getByRole('dialog')).toBeVisible()
          await page.screenshot({ path: join(folder as string, `13-install-dialog-${lang}-${size.width}.png`) })
          await page.keyboard.press('Escape')
        }
        if (name === '40-stopped-silent') {
          mock.refuse('E_SILENT')
          await page.locator('main .button.primary').click()
          await expect(page.locator('.banner.error')).toBeVisible()
          await save(name)
          mock.refuse('E_CONFIRM')
          await page.locator('main .act .quiet').click()
          await expect(page.getByRole('dialog')).toBeVisible()
          await page.screenshot({ path: join(folder as string, `43-cut-dialog-${lang}-${size.width}.png`) })
          await page.keyboard.press('Escape')
        }
        if (name === '19-done') {
          await page.locator('.home-key .button.primary').click()
          await save('19-done-key')
          await page.locator('header .quiet').last().click()
          await expect(page.getByRole('dialog')).toBeVisible()
          await page.screenshot({ path: join(folder as string, `25-help-${lang}-${size.width}.png`) })
          await page.keyboard.press('Escape')
        }
      }
      for (const [name, code] of [['37-lost', 4000], ['38-taken', 4409]] as const) {
        const tab = await page.context().newPage()
        await tab.setViewportSize(size)
        await page.goto('about:blank')
        const gone = await mockCompanion(tab, state({ screen: 'backup', stage: 3 }), { lang })
        await gone.open()
        await gone.drop(code)
        await expect(tab.getByRole('alert')).toBeVisible()
        await tab.screenshot({ path: join(folder as string, `${name}-${lang}-${size.width}.png`), fullPage: true })
        if (name === '38-taken') {
          const other = await page.context().newPage()
          await other.setViewportSize(size)
          await mockCompanion(tab, state({ screen: 'backup', stage: 3 }), { lang })
          const holder = await mockCompanion(page, state({ screen: 'backup', stage: 3 }), { lang })
          await holder.open()
          await mockCompanion(other, state({ screen: 'backup', stage: 3 }), { lang })
          await other.goto(`${new URL(page.url()).origin}/?lang=${lang}#code=${'A'.repeat(43)}`)
          await expect(other.locator('#stage-title')).toBeVisible()
          await other.screenshot({ path: join(folder as string, `39-open-elsewhere-${lang}-${size.width}.png`), fullPage: true })
          await other.close()
        }
        await tab.close()
      }
    })
  }
}

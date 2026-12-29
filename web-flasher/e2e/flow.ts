import { errors, expect, type Page } from '@playwright/test'
import { join } from 'node:path'
import { MockFastboot } from '../testkit/device'
import { approvedFile, expert, keyFiles, nonceOf, snap, type Rig } from './harness'

export interface Walk {
  until?: (heading: string) => boolean
  trace?: string[]
  shots?: string
  mac?: string
  name?: string
  onHeading?: (heading: string) => Promise<void>
  onDanger?: () => Promise<void>
}

const present = async (page: Page, name: string | RegExp, exact = false): Promise<boolean> =>
  (await page.getByRole('button', { name, exact }).count()) > 0

const chooseFolder = async (page: Page, label: string, folder: string): Promise<void> => {
  const webkit = page.context().browser()?.browserType().name() === 'webkit'
  try {
    await page.getByLabel(label).setInputFiles(folder, webkit ? { timeout: 10_000 } : {})
  } catch (error) {
    if (!webkit || !(error instanceof errors.TimeoutError)) throw error
  }
}

export const enter = async (page: Page): Promise<void> => {
  await page.goto('/')
  await expert(page)
  await page.getByRole('button', { name: 'Choose a folder for this session' }).click()
  await expect(page.getByRole('heading', { level: 2, name: 'Confirm that everything is ready' })).toBeVisible()
}

export const report = async (page: Page, rig: Rig, trial?: string): Promise<void> => {
  const nonce = await nonceOf(page)
  const line = rig.bench.report(nonce, trial)
  rig.firstReport ??= line
  await page.getByLabel('Answer from the Echo').fill(line)
  const cut = page.getByRole('checkbox', { name: /cut the power/i })
  if ((await cut.count()) > 0) await cut.check()
  await page.getByRole('button', { name: 'Check the answer' }).click()
}

const trialOf = async (page: Page): Promise<string | undefined> => {
  const text = await page.locator('main').innerText()
  if (text.includes('opendot-ota-restart try-a')) return 'a'
  if (text.includes('Paste all of these lines')) return 'b'
  return undefined
}

const checkInstructions = (text: string, trial?: string): void => {
  const inOrder = (...parts: string[]): void => {
    const places = parts.map((part) => text.indexOf(part))
    expect(places, parts.join(' | ')).not.toContain(-1)
    expect(places).toEqual([...places].sort((a, b) => a - b))
  }
  expect(text).not.toContain('/run/opendot/reachable')
  if (trial) {
    inOrder(
      'Open an SSH session to the Echo.',
      'Start the trial.',
      'Wait for the restart and open a new SSH session.',
      'Get the answer from the Echo within four minutes after the restart.',
      'About five and a half minutes after the restart',
      'An answer that you already have stays valid, even if you paste it later.',
      'No answer in time? Nothing is broken.',
      'start this trial again from the first step.',
      'Paste this one line in the SSH session:',
    )
    expect(text).not.toContain('two minutes')
  } else if (text.includes('The report must show the normal start again after the trial.')) {
    inOrder('Wait until the Echo has restarted by itself. This takes about five and a half minutes', 'Open an SSH session to the Echo.', 'Paste this one line in the SSH session:')
    expect(text).not.toContain('two minutes')
  } else {
    inOrder('Open an SSH session to the Echo.', 'Paste this one line in the SSH session:')
    expect(text).not.toContain('restarted by itself')
  }
}

export const walk = async (page: Page, rig: Rig, options: Walk = {}): Promise<string> => {
  const { bench } = rig
  let last = ''
  let same = 0
  let dangerSeen = false
  for (;;) {
    await page.waitForTimeout(150)
    const busy = await page.locator('.danger progress').count()
    if (busy > 0 && options.onDanger && !dangerSeen) {
      dangerSeen = true
      await options.onDanger()
    }
    if (busy > 0 || (await page.locator('.content[aria-busy="true"]').count()) > 0) continue
    const heading = (await page.locator('#stage-title').first().innerText()).trim()
    if (options.until?.(heading)) return heading
    const key = `${heading}|${await page.locator('main').innerText()}`
    same = key === last ? same + 1 : 0
    last = key
    if (same > 40) throw new Error(`stuck on: ${heading}\n${await page.locator('main').innerText()}`)
    if (same > 0) continue
    options.trace?.push(heading)
    await options.onHeading?.(heading)
    if (options.shots) await snap(page, `${options.shots}-${options.trace?.length ?? 0}`)
    if ((await page.getByLabel('Answer from the Echo').count()) > 0) {
      const trial = await trialOf(page)
      checkInstructions(await page.locator('main').innerText(), trial)
      await report(page, rig, trial)
    } else if (heading === 'Confirm that everything is ready') {
      for (const box of await page.getByRole('checkbox').all()) await box.check()
      await page.getByRole('button', { name: 'Continue' }).click()
    } else if (await present(page, 'Connect to the running flasher', true)) {
      await page.getByRole('button', { name: 'Connect to the running flasher', exact: true }).click()
    } else if (heading === 'Connect to the Echo' || (await present(page, 'Connect to the flasher'))) {
      const file = page.getByLabel('Choose the flasher image')
      if ((await file.count()) > 0 && (await page.getByText('The flasher image is in the session.').count()) === 0) await file.setInputFiles(join(bench.base, 'flasher.itb'))
      if (await present(page, 'Load the flasher')) await page.getByRole('button', { name: 'Load the flasher' }).click()
      else if (await present(page, 'Connect to U-Boot') && (await page.getByRole('button', { name: 'Connect to U-Boot' }).isEnabled())) {
        bench.usb = new MockFastboot()
        await page.getByRole('button', { name: 'Connect to U-Boot' }).click()
      } else if (await present(page, 'Connect to the flasher', true)) await page.getByRole('button', { name: 'Connect to the flasher', exact: true }).first().click()
    } else if ((await page.getByLabel('Type GO BACK to start').count()) > 0) {
      await page.getByLabel('Type GO BACK to start').fill('GO BACK')
      await page.getByRole('button', { name: 'Start going back' }).click()
    } else if (await present(page, 'Bring the old software back', true)) {
      await page.getByRole('button', { name: 'Bring the old software back', exact: true }).click()
    } else if (await present(page, 'Load the flasher', true)) {
      await page.getByRole('button', { name: 'Load the flasher', exact: true }).click()
    } else if (heading === 'Backup of the whole flash') {
      await page.getByRole('button', { name: 'Start the backup' }).click()
    } else if (heading === 'Prepare the way back') {
      await page.getByRole('button', { name: 'Check the backup and prepare the way back' }).click()
    } else if (heading === 'Second copy of the backup') {
      const choose = page.getByRole('button', { name: 'Choose a folder on another disk' })
      if ((await choose.count()) > 0) await choose.click()
      const make = page.getByRole('button', { name: 'Make and check the second copy' })
      if ((await choose.count()) > 0 || (await make.isEnabled())) {
        await make.click()
      } else {
        await page.getByText('Without a second copy').click()
        await page.getByLabel(/ONE COPY/).fill('ONE COPY')
        await page.getByRole('button', { name: 'Go on with one copy' }).click()
      }
    } else if (heading === 'Choose the release') {
      const [a, b] = bench.versions()
      await chooseFolder(page, 'Choose the release folder', bench.packageDir())
      await expect(page.getByText(/files were read/)).toBeVisible()
      if (bench.pair) await page.getByRole('radio', { name: /^A stamped pair/ }).check()
      for (const { suffix, path } of bench.uboots()) {
        await page.getByLabel(`Choose the U-Boot file${suffix}`, { exact: true }).setInputFiles(path)
        await expect(page.locator('.content[aria-busy="false"]')).toBeVisible()
      }
      await page.getByLabel('Choose the signed list of approved builds').setInputFiles(approvedFile(rig))
      await expect(page.locator('.content[aria-busy="false"]')).toBeVisible()
      await page.getByLabel('Build for slot A').selectOption(a)
      await page.getByLabel('Build for slot B').selectOption(b)
      for (const { suffix, sum } of bench.uboots()) await page.getByLabel(`SHA-256 of the U-Boot file${suffix}`, { exact: true }).fill(sum)
      await page.getByRole('checkbox', { name: /not from this folder/ }).check()
      await page.getByRole('button', { name: 'Check the release' }).click()
    } else if (heading === 'Keys for this Echo') {
      if (await present(page, 'Use this way')) {
        await page.getByRole('button', { name: 'Use this way' }).click()
      } else {
        for (const file of keyFiles(rig)) {
          const name = file.split('/').pop() as string
          await page.getByLabel(name, { exact: true }).setInputFiles(file)
          await expect(page.getByText(`${name}: present`)).toBeVisible()
        }
        await page.getByLabel('Wi-Fi address of the Echo').fill(options.mac ?? bench.mac())
        await page.getByLabel('Name of the device (optional)').fill(options.name ?? 'kitchen')
        await page.getByRole('button', { name: 'Check and save the keys' }).click()
      }
    } else if (await present(page, 'Run the dry run')) {
      await page.getByRole('button', { name: 'Run the dry run' }).click()
    } else if (await present(page, 'Connect to U-Boot', true)) {
      bench.usb = new MockFastboot()
      if (rig.firstReport) bench.decide(`rec=${bench.baselineSeq(rig.firstReport) + 3} fc=0 slot=b act=BOOT fit=ok`)
      await page.getByRole('button', { name: 'Connect to U-Boot', exact: true }).click()
    } else if (await present(page, 'Connect to the flasher', true)) {
      await page.getByRole('button', { name: 'Connect to the flasher', exact: true }).first().click()
    } else if (await present(page, 'Run this step', true)) {
      for (const box of await page.locator('.gate').getByRole('checkbox').all()) await box.check()
      await page.getByRole('button', { name: 'Run this step', exact: true }).click()
    } else if (await present(page, 'Close the flash and restart', true)) {
      await page.getByRole('button', { name: 'Close the flash and restart', exact: true }).click()
    } else {
      throw new Error(`no rule for: ${heading}\n${await page.locator('main').innerText()}`)
    }
  }
}

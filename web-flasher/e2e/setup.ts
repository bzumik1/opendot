import { execFileSync } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { build } from 'vite'
import { makeConfig, type Options } from '../scripts/config'
import { deviceRoot } from '../scripts/device-root'
import { testRelease } from '../testkit/usb-release'
import { release, TEST_KEY } from '../testkit/web-release'
import { link } from './bench'
import prepare from '../testkit/setup'
import { template } from '../testkit/setup'

const at = (path: string): string => fileURLToPath(new URL(path, import.meta.url))

const buildForUsb = async (): Promise<void> => {
  const { plan, files, json, signature, ramUboot } = testRelease()
  const planFile = at('../node_modules/.testkit/usb-plan.json')
  writeFileSync(planFile, JSON.stringify(plan))
  const make = async (options: Options): Promise<void> => {
    const config = makeConfig({ ...options, plan: planFile, release: { json, signature, ramUboot } })
    if (link) config.plugins?.push(deviceRoot(link))
    await build(config)
  }
  const page = at('../dist-test/hosted/echo')
  await make({ target: 'hosted', outDir: page })
  await make({ target: 'companion', root: at('usb'), outDir: at('../dist-test/hosted/usb') })
  mkdirSync(join(page, 'release'))
  for (const [name, data] of files) writeFileSync(join(page, 'release', name), data)
}

export default async (): Promise<void> => {
  prepare()
  const root = fileURLToPath(new URL('..', import.meta.url))
  execFileSync('node', ['scripts/build.mjs'], {
    cwd: root,
    stdio: 'inherit',
    env: { ...process.env, OPENDOT_PLAN: `${template}/plan.json`, ...(link ? { OPENDOT_DEVICE_ROOT: link } : {}) },
  })
  const plan = fileURLToPath(new URL('../node_modules/.testkit/web-plan.json', import.meta.url))
  writeFileSync(plan, JSON.stringify({ ...JSON.parse(readFileSync(`${template}/plan.json`, 'utf8')), releaseKeys: [TEST_KEY] }))
  await build(makeConfig({ target: 'hosted', outDir: at('../dist-test/hosted/web'), plan, release: release() }))
  await build(makeConfig({ target: 'hosted', root: at('contact'), outDir: at('../dist-test/hosted/contact'), plan, release: release() }))
  const vaultPlan = fileURLToPath(new URL('../node_modules/.testkit/vault-plan.json', import.meta.url))
  const small = JSON.parse(readFileSync(`${template}/plan.json`, 'utf8'))
  writeFileSync(vaultPlan, JSON.stringify({ ...small, releaseKeys: [TEST_KEY], limits: { ...small.limits, nandChunk: 2 * small.limits.peb } }))
  await build(makeConfig({ target: 'hosted', root: fileURLToPath(new URL('vault', import.meta.url)), outDir: fileURLToPath(new URL('../dist-test/hosted/vault', import.meta.url)), plan: vaultPlan }))
  await buildForUsb()
}

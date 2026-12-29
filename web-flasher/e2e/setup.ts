import { execFileSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { build } from 'vite'
import { makeConfig } from '../scripts/config'
import { release, TEST_KEY } from '../testkit/web-release'
import { link } from './bench'
import prepare from '../testkit/setup'
import { template } from '../testkit/setup'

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
  await build(makeConfig({ target: 'hosted', outDir: fileURLToPath(new URL('../dist-test/hosted/web', import.meta.url)), plan, release: release() }))
}

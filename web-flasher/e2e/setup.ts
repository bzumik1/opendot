import { execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { link } from './bench'
import prepare from '../testkit/setup'
import { template } from '../testkit/setup'

export default (): void => {
  prepare()
  const root = fileURLToPath(new URL('..', import.meta.url))
  execFileSync('node', ['scripts/build.mjs'], {
    cwd: root,
    stdio: 'inherit',
    env: { ...process.env, OPENDOT_PLAN: `${template}/plan.json`, ...(link ? { OPENDOT_DEVICE_ROOT: link } : {}) },
  })
}

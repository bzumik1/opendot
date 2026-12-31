import { rmSync } from 'node:fs'
import { resolve } from 'node:path'
import { build } from 'vite'
import { here, makeConfig } from './config.ts'
import { deviceRoot } from './device-root.ts'

const plan = process.env.OPENDOT_PLAN ? resolve(process.env.OPENDOT_PLAN) : null
const test = plan !== null

const root = process.env.OPENDOT_DEVICE_ROOT

for (const target of ['hosted', 'companion']) {
  const outDir = resolve(here, test ? 'dist-test' : 'dist', target)
  rmSync(outDir, { recursive: true, force: true })
  const config = makeConfig({ target, outDir, plan })
  if (test && root) config.plugins.push(deviceRoot(root))
  await build(config)
}

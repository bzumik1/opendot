import { rmSync } from 'node:fs'
import { resolve } from 'node:path'
import { build } from 'vite'
import { here, makeConfig } from './config.ts'

const plan = process.env.OPENDOT_PLAN ? resolve(process.env.OPENDOT_PLAN) : null
const test = plan !== null

const root = process.env.OPENDOT_DEVICE_ROOT
const moved = {
  name: 'opendot-device-root',
  enforce: 'pre',
  transform(code, id) {
    if (!id.endsWith('/src/core/od1.ts')) return null
    if (!code.includes("root: ''")) throw new Error('od1.ts has no device root to move')
    return code.replace("root: ''", `root: ${JSON.stringify(root)}`)
  },
}

for (const target of ['hosted', 'companion']) {
  const outDir = resolve(here, test ? 'dist-test' : 'dist', target)
  rmSync(outDir, { recursive: true, force: true })
  const config = makeConfig({ target, outDir, plan })
  if (test && root) config.plugins.push(moved)
  await build(config)
}

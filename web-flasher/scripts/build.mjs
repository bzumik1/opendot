import { rmSync } from 'node:fs'
import { resolve } from 'node:path'
import { build } from 'vite'
import { here, makeConfig } from './config.ts'

const plan = process.env.OPENDOT_PLAN ? resolve(process.env.OPENDOT_PLAN) : null
const test = plan !== null

for (const target of ['hosted', 'companion']) {
  const outDir = resolve(here, test ? 'dist-test' : 'dist', target)
  rmSync(outDir, { recursive: true, force: true })
  await build(makeConfig({ target, outDir, plan }))
}

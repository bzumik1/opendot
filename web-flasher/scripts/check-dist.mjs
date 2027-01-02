import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { here } from './config.ts'
import { checkDist, releaseProblems, releaseSwitch } from './check-lib.ts'

const root = process.argv[2] ? resolve(process.argv[2]) : resolve(here, 'dist')
const plan = JSON.parse(readFileSync(resolve(here, 'shared/plan.json'), 'utf8'))
let release
try {
  release = releaseSwitch(process.env.OPENDOT_RELEASE)
} catch (error) {
  console.error(`check-dist: ${error.message}`)
  process.exit(1)
}
let bad = 0
for (const problem of releaseProblems(plan, release)) {
  console.error(`plan: ${problem}`)
  bad += 1
}
for (const target of ['hosted', 'companion']) {
  const problems = checkDist(resolve(root, target), target)
  for (const problem of problems) console.error(`${target}: ${problem}`)
  bad += problems.length
}
if (bad > 0) {
  console.error(`check-dist: ${bad} problem(s)`)
  process.exit(1)
}
console.log('check-dist: both builds are clean')

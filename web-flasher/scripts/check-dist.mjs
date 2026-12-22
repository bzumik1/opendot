import { resolve } from 'node:path'
import { here } from './config.ts'
import { checkDist } from './check-lib.ts'

const root = process.argv[2] ? resolve(process.argv[2]) : resolve(here, 'dist')
let bad = 0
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

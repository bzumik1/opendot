import parts from '../companion-parts.json' with { type: 'json' }
import playwright from '../playwright.config.ts'
import vitest from '../vitest.config.ts'
import { checkPlaywright, checkVitest } from './check-config-lib.ts'

const problems = [...checkVitest(vitest, parts.vitest), ...checkPlaywright(playwright)]
for (const problem of problems) console.error(problem)
if (problems.length > 0) {
  console.error(`check-config: ${problems.length} problem(s)`)
  process.exit(1)
}
console.log('check-config: Vitest and Playwright take every test of the page')

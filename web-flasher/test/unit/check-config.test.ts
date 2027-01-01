import { expect, test } from 'vitest'
import { checkPlaywright, checkVitest } from '../../scripts/check-config-lib'

type Options = Record<string, unknown>

const unit = (more: Options = {}): Options => ({ define: {}, test: { name: 'unit', include: ['test/unit/**/*.test.ts'], testTimeout: 1, ...more } })
const vitest = (projects: unknown[], more: Options = {}): Options => ({ test: { maxWorkers: 5, projects, ...more } })
const playwright = (more: Options = {}): Options => ({ testDir: 'e2e', testMatch: '*.spec.ts', workers: 1, ...more })

test('accepts projects that take their whole folder', () => {
  expect(checkVitest(vitest([unit()]), ['unit'])).toEqual([])
  expect(checkPlaywright(playwright())).toEqual([])
})

test('refuses projects that differ from the list', () => {
  const late = { test: { name: 'late', include: ['test/late/**/*.test.ts'] } }
  expect(checkVitest(vitest([unit(), late]), ['unit'])).toEqual(['vitest.config.ts: the projects are ["unit","late"], but the list has ["unit"]'])
  expect(checkVitest(vitest([unit()]), ['unit', 'late'])).toEqual(['vitest.config.ts: the projects are ["unit"], but the list has ["unit","late"]'])
  expect(checkVitest(vitest([unit(), { test: { include: ['test/unit/**/*.test.ts'] } }]), ['unit'])).not.toEqual([])
})

test.each([['a path', './late/vitest.config.ts'], ['a function', () => unit()], ['a project without tests', { define: {} }]])('refuses %s in place of a project', (_, project) => {
  expect(checkVitest(vitest([unit(), project]), ['unit'])).toContain('vitest.config.ts: a project is not written out')
})

test.each([undefined, null, () => vitest([unit()]), {}, { test: {} }])('refuses a configuration it cannot read: %s', (config) => {
  expect(checkVitest(config, ['unit'])).toEqual(['vitest.config.ts: no projects found'])
})

test('refuses a project that takes fewer files', () => {
  for (const include of [['test/unit/[a-o]*.test.ts'], [], undefined, ['test/unit/**/*.test.ts', '!test/unit/a.test.ts']])
    expect(checkVitest(vitest([unit({ include })]), ['unit'])).toEqual(['vitest project unit: must include exactly test/unit/**/*.test.ts'])
})

test('refuses every other option of Vitest, wherever it stands', () => {
  for (const key of ['exclude', 'testNamePattern', 'dir', 'passWithNoTests']) {
    expect(checkVitest(vitest([unit({ [key]: 'x' })]), ['unit'])).toEqual([`vitest project unit: ${key} is not known here and could leave tests out`])
    expect(checkVitest(vitest([unit()], { [key]: 'x' }), ['unit'])).toEqual([`vitest.config.ts: ${key} is not known here and could leave tests out`])
  }
  expect(checkVitest(vitest([{ ...unit(), root: 'src' }]), ['unit'])).toEqual(['vitest project unit: root is not known here and could leave tests out'])
  expect(checkVitest({ ...vitest([unit()]), root: 'src' }, ['unit'])).toEqual(['vitest.config.ts: root is not known here and could leave tests out'])
})

test('refuses a Playwright configuration that takes fewer tests', () => {
  const fewer = 'playwright.config.ts: must take every *.spec.ts in e2e'
  expect(checkPlaywright(playwright({ testMatch: '*r.spec.ts' }))).toEqual([fewer])
  expect(checkPlaywright(playwright({ testDir: 'e2e/vault' }))).toEqual([fewer])
  expect(checkPlaywright(undefined)).toEqual(['playwright.config.ts: no configuration found'])
  for (const key of ['testIgnore', 'grep', 'grepInvert', 'shard', 'projects', 'maxFailures'])
    expect(checkPlaywright(playwright({ [key]: 'x' }))).toEqual([`playwright.config.ts: ${key} is not known here and could leave tests out`])
})

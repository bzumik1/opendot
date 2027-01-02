import { isDeepStrictEqual } from 'node:util'

type Options = Record<string, unknown>

const PROJECT = ['define', 'resolve', 'test']
const TEST = ['name', 'include', 'globalSetup', 'testTimeout', 'hookTimeout']
const PLAYWRIGHT = ['testDir', 'testMatch', 'timeout', 'expect', 'workers', 'fullyParallel', 'reporter', 'globalSetup', 'use', 'webServer']

const isOptions = (value: unknown): value is Options => typeof value === 'object' && value !== null && !Array.isArray(value)

const others = (where: string, options: Options, known: string[]): string[] =>
  Object.keys(options).filter((key) => !known.includes(key)).map((key) => `${where}: ${key} is not known here and could leave tests out`)

const checkProject = (project: unknown): string[] => {
  if (!isOptions(project) || !isOptions(project.test)) return ['vitest.config.ts: a project is not written out']
  const { name, include } = project.test
  const where = `vitest project ${String(name)}`
  return [
    ...(isDeepStrictEqual(include, [`test/${String(name)}/**/*.test.ts`]) ? [] : [`${where}: must include exactly test/${String(name)}/**/*.test.ts`]),
    ...others(where, project, PROJECT),
    ...others(where, project.test, TEST),
  ]
}

export const checkVitest = (config: unknown, listed: string[]): string[] => {
  if (!isOptions(config) || !isOptions(config.test) || !Array.isArray(config.test.projects)) return ['vitest.config.ts: no projects found']
  const { projects } = config.test
  const names = projects.map((project) => (isOptions(project) && isOptions(project.test) ? project.test.name : undefined))
  return [
    ...(isDeepStrictEqual(names, listed) ? [] : [`vitest.config.ts: the projects are ${JSON.stringify(names)}, but the list has ${JSON.stringify(listed)}`]),
    ...others('vitest.config.ts', config, ['test']),
    ...others('vitest.config.ts', config.test, ['projects', 'maxWorkers']),
    ...projects.flatMap(checkProject),
  ]
}

export const checkPlaywright = (config: unknown): string[] => {
  if (!isOptions(config)) return ['playwright.config.ts: no configuration found']
  return [
    ...(config.testDir === 'e2e' && config.testMatch === '*.spec.ts' ? [] : ['playwright.config.ts: must take every *.spec.ts in e2e']),
    ...others('playwright.config.ts', config, PLAYWRIGHT),
  ]
}

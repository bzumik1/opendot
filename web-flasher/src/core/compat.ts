const CHECKS = [
  'partitions',
  'bl2-copies',
  'bl2-build',
  'volume-table',
  'tee-equal',
  'tee-version',
  'scp-equal',
  'scp-version',
  'mcupm-equal',
  'mcupm-version',
  'rollback-uboot_a',
  'rollback-uboot_b',
  'rollback-tee1',
  'rollback-tee2',
  'misc',
  'identity',
]
const SYSTEMS = ['windows', 'mac', 'linux', 'other']
const BROWSERS = ['chromium', 'firefox', 'safari', 'other']
const RELEASE = /^\d{1,3}\.\d{1,3}(\.\d{1,3})?$/
const ISSUES = 'https://github.com/bzumik1/opendot/issues/new'
const TITLE = 'Unsupported Echo Dot 5'

export interface CompatInput {
  checks: readonly string[]
  release: string | null
  system: string
  browser: string
}

const oneOf = (allowed: string[], value: string): string => (allowed.includes(value) ? value : 'other')

const differing = (checks: readonly string[]): string[] => {
  const known = CHECKS.filter((id) => checks.includes(id))
  return checks.some((id) => !CHECKS.includes(id)) ? [...known, 'other'] : known
}

export const compatReport = (input: CompatInput): string =>
  [
    'The installer does not support this Echo Dot 5. Nothing was changed on it.',
    '',
    `- Release: ${input.release !== null && RELEASE.test(input.release) ? input.release : 'unknown'}`,
    `- Computer: ${oneOf(SYSTEMS, input.system)}`,
    `- Browser: ${oneOf(BROWSERS, input.browser)}`,
    '',
    'Checks that differ:',
    '',
    ...differing(input.checks).map((id) => `- ${id}`),
  ].join('\n')

export const compatLink = (input: CompatInput): string => {
  const link = new URL(ISSUES)
  link.searchParams.set('title', TITLE)
  link.searchParams.set('body', compatReport(input))
  return link.toString()
}

import { describe, expect, test } from 'vitest'
import { compatLink, compatReport, type CompatInput } from '../../src/core/compat'

const IDS = [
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

const normal: CompatInput = { checks: ['misc', 'volume-table'], release: '1.0', system: 'mac', browser: 'chromium' }
const report = (over: Partial<CompatInput>): string => compatReport({ ...normal, ...over })
const decoded = (input: CompatInput): string => new URL(compatLink(input)).searchParams.get('body') ?? ''
const listed = (text: string): string[] => (text.split('Checks that differ:\n\n')[1] ?? '').split('\n')

const hostile = [
  'something-new',
  'misc 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08',
  'aa:bb:cc:dd:ee:ff',
  '192.0.2.17',
  '/var/opendot/session-1',
  'misc\nsecret-line',
  '[click](https://example.org)',
  '<img src=x onerror=alert(1)>',
  'toString',
  'MISC',
]

describe('report of an unsupported Echo', () => {
  test('the exact text of a normal case', () => {
    expect(compatReport(normal)).toBe(
      [
        'The installer does not support this Echo Dot 5. Nothing was changed on it.',
        '',
        '- Release: 1.0',
        '- Computer: mac',
        '- Browser: chromium',
        '',
        'Checks that differ:',
        '',
        '- volume-table',
        '- misc',
      ].join('\n'),
    )
  })

  test('every known check appears, in a fixed order', () => {
    expect(listed(report({ checks: [...IDS].reverse() }))).toEqual(IDS.map((id) => `- ${id}`))
    for (const id of IDS) expect(listed(report({ checks: [id] })), id).toEqual([`- ${id}`])
  })

  test.each(hostile)('an unknown check becomes other: %j', (value) => {
    const input = { ...normal, checks: ['misc', value] }
    expect(listed(compatReport(input))).toEqual(['- misc', '- other'])
    expect(compatReport(input)).not.toContain(value)
    expect(decoded(input)).toBe(compatReport(input))
    expect(decodeURIComponent(compatLink(input).replace(/\+/g, ' '))).not.toContain(value)
  })

  test('many unknown checks are named once', () => {
    expect(listed(report({ checks: hostile }))).toEqual(['- other'])
  })

  test.each(['v1.0', '1', '1.0-rc1', '0.0-demo', '1.0\nsecret', '1234.0', '2026-12-28', '192.0.2.17', '/tmp/1.0', ''])('a strange release is unknown: %j', (release) => {
    expect(report({ release })).toContain('- Release: unknown\n')
  })

  test('release numbers and a missing release', () => {
    expect(report({ release: '12.34.567' })).toContain('- Release: 12.34.567\n')
    expect(report({ release: null })).toContain('- Release: unknown\n')
  })

  test('a strange system or browser is other', () => {
    const text = report({ system: 'Mac OS X 15.1', browser: 'Chrome/141.0.7390.54' })
    expect(text).toContain('- Computer: other\n- Browser: other\n')
    expect(text).not.toMatch(/15\.1|141/)
  })

  test('stays short for any number of checks', () => {
    const checks = [...Array.from({ length: 10000 }, (_, at) => `unknown-${at}`), ...IDS, ...IDS]
    expect(report({ checks }).length).toBeLessThanOrEqual(1500)
  })

  test('the link opens a new issue with a fixed title and nothing else', () => {
    const link = new URL(compatLink(normal))
    expect(`${link.origin}${link.pathname}`).toBe(['https:', '', 'github.com', 'bzumik1', 'opendot', 'issues', 'new'].join('/'))
    expect([...link.searchParams.keys()]).toEqual(['title', 'body'])
    expect(link.searchParams.get('title')).toBe('Unsupported Echo Dot 5')
    expect(link.searchParams.get('body')).toBe(compatReport(normal))
    expect(link.hash).toBe('')
  })
})

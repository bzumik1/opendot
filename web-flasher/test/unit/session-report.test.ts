import { expect, test } from 'vitest'
import type { Snapshot } from '../../src/core/backend'
import { needsGate } from '../../src/ui/gate'
import { sessionReport } from '../../src/ui/session-report'
import { stepIndex } from '../../src/core/plan'

const address = (separator: string): string => ['02', '00', '5e', '10', '20', '3f'].join(separator)

const home = ['', 'Users', 'someone', 'OpenDot session'].join('/')

const snap = (over: Partial<Snapshot> = {}): Snapshot => ({
  version: 1, host: 'companion', folder: home, second: '/Volumes/Other disk/copy', nonce: '0011223344556677', at: 'x',
  mode: 'forward', position: stepIndex('attach-1'), rollback: null, started: false, canRollback: false, canGoBack: false, link: 'none', busy: null, error: null,
  log: [], verified: [], seq: 4, flasher: true, versions: [], approved: true, uboots: [], pair: true, releases: { a: '1.0-a', b: '1.0-b' }, keys: null, keyFiles: [],
  helper: [], unconfirmed: [], mirror: 'kept', kept: true, first: 'a', barred: false, stamped: null, seen: null, demo: null, ...over,
})

test('the report holds the steps and the error, and no address, path or nonce', () => {
  const text = sessionReport(
    snap({
      log: [`address ${address(':')} and ${address('-').toUpperCase()}`, 'asked 0011223344556677', `kept in ${home}`, 'copy in /Volumes/Other disk/copy', 'file /private/var/x/y.bin'],
      verified: ['VERIFIED system_b 303104 bytes'],
      error: { code: 'E_LINK', text: `No answer at ${home}` },
    }),
    new Date(0),
    'macOS',
  )
  expect(text).toContain('1970-01-01T00:00:00.000Z')
  expect(text).toContain('E_LINK')
  expect(text).toContain('VERIFIED system_b 303104 bytes')
  expect(text).toContain('slot A 1.0-a, slot B 1.0-b')
  for (const secret of [address(':'), address('-').toUpperCase(), '0011223344556677', 'someone', 'Other disk', '/private']) expect(text).not.toContain(secret)
})

test('the confirmation is asked before the first write only', () => {
  expect(needsGate(snap())).toBe(true)
  expect(needsGate(snap({ started: true }))).toBe(false)
  expect(needsGate(snap({ canRollback: true }))).toBe(false)
  expect(needsGate(snap({ mode: 'rollback', rollback: 'write' }))).toBe(false)
  expect(needsGate(snap({ position: stepIndex('package') }))).toBe(false)
})

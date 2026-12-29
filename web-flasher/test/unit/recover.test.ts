import type { ComponentChildren, VNode } from 'preact'
import { expect, test } from 'vitest'
import type { Snapshot } from '../../src/core/backend'
import { stepIndex } from '../../src/core/plan'
import { asksForSecond } from '../../src/ui/backup'
import { Recover, mayCut } from '../../src/ui/recover'

const words = (node: ComponentChildren): string => {
  if (Array.isArray(node)) return node.map(words).join('\n')
  if (typeof node === 'object' && node !== null && 'props' in node) return words((node as VNode<{ children?: ComponentChildren }>).props.children)
  return node === null || node === undefined || typeof node === 'boolean' ? '' : String(node)
}

const at = (id: string, over: Partial<Snapshot> = {}): Snapshot =>
  ({ mode: 'forward', position: stepIndex(id), pair: false, rollback: null, canRollback: false, started: false, busy: null, link: 'none', seen: 'none', ...over }) as Snapshot

const shown = (snap: Snapshot | null, lost = false): string => words(Recover({ snap, lost, leave: () => undefined, goBack: null }))

const CUT = /cut the power for 10 seconds/
const STOP = /You can stop here/

test('no part of the help advises to cut the power while a write may run', () => {
  const written = { canRollback: true }
  const busy = { label: 'x', done: 0, total: 0, danger: true }
  const open: [string, Snapshot | null, boolean][] = [
    ['connected before the first write', at('backup', { link: 'serial' }), false],
    ['a flasher on USB before the first write', at('backup', { seen: 'serial' }), false],
    ['busy before the first write', at('backup', { busy: { ...busy, danger: false } }), false],
    ['lost before the first write', at('backup'), true],
    ['connected', at('system-b', { ...written, link: 'serial' }), false],
    ['between two writes', at('system-b', written), false],
    ['a write is open', at('uboot-a', { ...written, started: true }), false],
    ['a write runs', at('uboot-a', { ...written, busy }), false],
    ['lost at a report', at('fit-1', written), true],
    ['the way back writes', at('fit-1', { mode: 'rollback', rollback: 'write', started: true }), false],
    ['no session', null, false],
  ]
  for (const [name, snap, lost] of open) {
    expect(mayCut(snap, lost), name).toBe(false)
    const text = shown(snap, lost)
    expect(text, name).not.toMatch(CUT)
    expect(text, name).not.toMatch(STOP)
    expect(text, name).toContain('Do not cut the power.')
  }
})

test('the help advises a power cut where no write can be open', () => {
  const closed: [string, Snapshot][] = [
    ['before the first write', at('backup')],
    ['at a report', at('fit-1', { canRollback: true })],
    ['at the end of the way back', at('fit-1', { mode: 'rollback', rollback: 'check' })],
  ]
  for (const [name, snap] of closed) {
    expect(mayCut(snap, false), name).toBe(true)
    expect(shown(snap), name).toMatch(CUT)
  }
  expect(shown(at('backup'))).toMatch(STOP)
})

test('a session that only goes back is not told to start the program again for its second folder', () => {
  expect(asksForSecond({ mirror: 'lost', barred: true })).toBe(false)
  expect(asksForSecond({ mirror: 'lost', barred: false })).toBe(true)
  expect(asksForSecond({ mirror: 'kept', barred: false })).toBe(false)
})

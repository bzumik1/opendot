import { describe, expect, test, vi } from 'vitest'
import { hex, sha, utf8 } from '../../src/core/bytes'
import { knownEcho } from '../../testkit/known-echo'
import { softUnit } from '../../testkit/soft-unit'
import { codeOf, webRig } from '../../testkit/web-rig'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))
vi.mock('../../shared/plan.json', async (original) => (await import('../../testkit/small-plan')).small(await original(), { cache: 2 }))

const echo = knownEcho()

const rig = () => {
  const unit = softUnit(echo)
  const r = webRig(unit)
  return { unit, r, tried: () => r.world.consoleLines.filter((line) => line.includes('try-a')).length }
}

const word = (value: string): string => `${hex(utf8(value))}00`

const tampered = (line: string, field: string, value: string): string => {
  const [, body] = /^OPENDOT-REPORT 1 (.*) sum=[0-9a-f]{8}$/.exec(line) as RegExpExecArray
  const changed = (body as string).replace(new RegExp(` ${field}=\\S+`), ` ${field}=${value}`)
  return `OPENDOT-REPORT 1 ${changed} sum=${sha(utf8(changed)).slice(0, 8)}`
}

describe('the first report', () => {
  test.each([
    ['slot', word('a'), 'E_FLASHSTATE', 'restore'],
    ['seq', '00000005', 'E_FLASHSTATE', 'restore'],
    ['reason', word('watchdog'), 'E_FLASHSTATE', 'restore'],
    ['fit', '1'.repeat(64), 'E_FLASHSTATE', 'restore'],
    ['uboot', word('another'), 'E_FLASHSTATE', 'restore'],
    ['trial', '00000001', 'E_FLASHSTATE', 'restore'],
    ['mac', '2'.repeat(64), 'E_ADDRESS', 'help'],
  ])('another %s stops at once', async (field, value, code, kind) => {
    const { r, tried } = rig()
    r.world.answers.report = (line) => tampered(line, field, value)
    expect(await codeOf(r.install())).toBe(code)
    expect(r.simple()).toMatchObject({ screen: 'stopped', problem: { code, kind }, web: { installed: true } })
    expect(tried()).toBe(0)
    expect(await codeOf(r.act({ go: 'retry' }))).toBe('E_STATE')
  })

  test('silence is waited out with one more cold start', async () => {
    const { r, tried } = rig()
    r.world.answers.report = () => null
    await r.install()
    expect(r.simple()).toMatchObject({ screen: 'done', problem: null, result: { started: false, reserve: 'waiting' } })
    expect(r.person.seen.filter((at) => at.startsWith('plug/again/'))).toEqual(['plug/again/unplug', 'plug/again/wait', 'plug/again/replug'])
    expect(tried()).toBe(0)
  })
})

describe('the reserve system', () => {
  test('that never started stays unknown', async () => {
    const { unit, r, tried } = rig()
    unit.faults.noTrial = true
    await r.install()
    expect(r.simple()).toMatchObject({ screen: 'done', result: { started: true, reserve: 'unknown' } })
    expect(tried()).toBe(1)
  })

  test('that does not hand over again is told, and the trial is not repeated', async () => {
    const { unit, r, tried } = rig()
    unit.faults.noReturn = true
    expect(await codeOf(r.install())).toBe('E_RETURN')
    expect(r.simple()).toMatchObject({ screen: 'stopped', problem: { code: 'E_RETURN', kind: 'help' } })
    expect(await codeOf(r.act({ go: 'retry' }))).toBe('E_STATE')
    expect(tried()).toBe(1)
  })

  test('silence after the order of the trial is not a success', async () => {
    const { r, tried } = rig()
    r.world.answers.report = (line) => (tried() ? null : line)
    expect(await codeOf(r.install())).toBe('E_RETURN')
    expect(tried()).toBe(1)
  })
})

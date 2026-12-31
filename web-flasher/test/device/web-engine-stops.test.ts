import { afterEach, describe, expect, test, vi } from 'vitest'
import { DeviceUnit } from '../../testkit/device-unit'
import { codeOf, webRig } from '../../testkit/web-rig'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))

const open: DeviceUnit[] = []

const unitWith = (fault?: string): DeviceUnit => {
  const unit = new DeviceUnit(undefined, fault)
  open.push(unit)
  return unit
}

afterEach(() => {
  for (const unit of open.splice(0)) unit.dispose()
})

describe('an installation that must stop', () => {
  test('settings of an earlier installation stop it before the first write', async () => {
    const unit = unitWith('has-techo5')
    const before = new Map(unit.rules.volumes.map(({ name }) => [name, unit.volume(name)]))
    const r = webRig(unit)
    expect(await codeOf(r.install())).toBe('E_DEVICE')
    expect(r.simple()).toMatchObject({ screen: 'stopped', problem: { code: 'E_DEVICE', kind: 'help', checks: ['userdata'], interrupted: false } })
    expect(unit.commands.at(-1)).toMatch(/^access undo /)
    for (const [name, data] of before) expect(unit.volume(name).equals(data), name).toBe(true)
    expect(unit.userdata()).toEqual({
      'data/factory.prop': Buffer.from('factory\n').toString('hex'),
      'techo5-linux/wlan-mac': Buffer.from('02:00:00:00:00:01\n').toString('hex'),
    })
  })

  test('a power cut in the first write stops it, and nothing more is sent', async () => {
    const unit = unitWith()
    const others = ['uboot_a', 'uboot_b', 'boot_a', 'system_a', 'cache'].map((name) => [name, unit.volume(name)] as const)
    unit.faults({ tear: { volume: 'system_b' } })
    const r = webRig(unit)
    expect(await codeOf(r.install())).toBe('E_LINK')
    expect(r.simple()).toMatchObject({ screen: 'stopped', problem: { code: 'E_LINK', kind: 'retry', interrupted: true } })
    expect(unit.commands.at(-1)).toMatch(/^write system_b /)
    expect(unit.torn('system_b')).toBe(true)
    expect(unit.volume('boot_b').every((byte) => byte === 0xff)).toBe(true)
    for (const [name, data] of others) expect(unit.volume(name).equals(data), name).toBe(true)
  })
})

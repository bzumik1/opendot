import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { describe, expect, test } from 'vitest'
import { expectedAt, plan, rollbackOrder, stepAt, stepIndex, stepsFor, writesOf } from '../../src/core/plan'
import { PRODUCT, VENDOR } from '../../src/host/serial'
import { t } from '../../src/ui/text'

const FORBIDDEN = /^(tee\d|idme_nand|persist|misc|mcupm_|scp_)/
const KNOWN_GAPS = [
  'Start without USB', 'Refused way back after the third unplugging', 'Old kit image', 'Second write', 'Commands on the Echo', 'Older backup',
  'Newer original software', 'Way back without an end', 'OpenDot without a trace',
]
const BROWSER_GAPS = [
  'The programs on the side of the Echo', 'Going on after an interruption', 'The way back', 'A second Echo in the same browser', 'Unseen start',
  'Old kit image', 'Second write', 'Commands on the Echo', 'OpenDot without a trace', 'Late port', 'Report of another Echo', 'One damaged report', 'Stalled download',
  'Two Echos on one computer', 'Test numbers for USB', 'Setting in advance', 'Tests with the real programs',
]
const BEFORE = ['backup', 'extract', 'copy', 'package', 'keys']

const writes = plan.forward.map((step, index) => ({ step, index })).filter(({ step }) => step.kind === 'write')

describe('the plan', () => {
  test('no release key is added while a known gap is open, and the docs name every one', () => {
    const docs = readFileSync(new URL('../../../docs/web-flasher.md', import.meta.url), 'utf8')
    const listed = (from: string, to: string): string[] => {
      const part = docs.split(from)[1]?.split(to)[0]
      expect(part, `the docs have the list after "${from.trim()}"`).toBeDefined()
      return (part as string).split('\n').slice(1).filter((line) => line.trim() !== '').map((line) => /^- \*\*(.+?)\.\*\* /.exec(line)?.[1] ?? line)
    }
    expect(listed('\nKnown gaps. ', '\n###')).toEqual(KNOWN_GAPS)
    expect(listed('\nWhat it has not got yet:', '\n\nThe order differs')).toEqual(BROWSER_GAPS)
    const open = [...KNOWN_GAPS, ...BROWSER_GAPS]
    if (open.length > 0) expect(plan.releaseKeys, `close first: ${open.join(', ')}`).toEqual([])
  })

  test('ids are unique and the order of kinds is sane', () => {
    const ids = plan.forward.map((step) => step.id)
    expect(new Set(ids).size).toBe(ids.length)
    expect(plan.forward[0]?.id).toBe('preflight')
    expect(plan.forward.at(-1)?.kind).toBe('finish')
  })

  test('the installer stages have a USB identity of their own, and the test numbers never go with a release key', () => {
    const { serial, loader, installer } = plan.usb
    expect(serial).toMatch(/^[\x21-\x7e]{1,32}$/)
    expect(loader).not.toEqual(installer)
    for (const { vendorId, productId } of [loader, installer]) {
      expect([0x0525, 0x0e8d, 0x18d1]).not.toContain(vendorId)
      if (plan.releaseKeys.length > 0) expect(vendorId === 0x1209 && productId < 0x10).toBe(false)
    }
  })

  test('the help beside the connect button names the USB numbers of the plan, and the ones that the direct mode finds', () => {
    const pair = (...ids: number[]): string => ids.map((id) => id.toString(16).padStart(4, '0')).join(':')
    const { fastboot, serial } = plan.device
    const { vendorId, productId } = plan.usb.installer
    const [all, direct] = t.wiring.ids.split(' In direct mode ')
    expect(all?.match(/[0-9a-f]{4}:[0-9a-f]{4}/g)).toEqual([pair(fastboot.vendor, fastboot.product), pair(serial.vendor, serial.product), pair(vendorId, productId)])
    expect(direct?.match(/[0-9a-f]{4}:[0-9a-f]{4}/g)).toEqual([pair(VENDOR, PRODUCT)])
  })

  test('no forbidden volume is writable or a write target, forward or back', () => {
    for (const name of plan.writable) expect(name).not.toMatch(FORBIDDEN)
    for (const { step } of writes) expect(step.volume).not.toMatch(FORBIDDEN)
    for (const slot of ['a', 'b'] as const) {
      for (const { step } of rollbackOrder(slot)) {
        const volume = step.replace(/^cache .*/, 'cache').split(' ')[0] as string
        expect(volume).not.toMatch(FORBIDDEN)
        expect(plan.writable.concat('userdata')).toContain(volume)
      }
    }
    for (const { step } of writes) expect(plan.writable).toContain(step.volume)
  })

  test('every write comes after backup, extraction, copy, package and keys', () => {
    const first = Math.min(...writes.map(({ index }) => index))
    for (const kind of BEFORE) {
      const at = plan.forward.findIndex((step) => step.kind === kind)
      expect(at).toBeGreaterThanOrEqual(0)
      expect(at).toBeLessThan(first)
    }
    expect(stepIndex('attach-1')).toBeLessThan(first)
    expect(stepIndex('provision')).toBeLessThan(first)
  })

  test('every write is preceded by an attach and followed by a leave before the next report', () => {
    for (const { index } of writes) {
      let back = index - 1
      while (back > 0 && plan.forward[back]?.kind === 'write') back--
      expect(['attach', 'provision']).toContain(plan.forward[back]?.kind)
    }
    for (let i = 0; i < plan.forward.length; i++) {
      if (plan.forward[i]?.kind !== 'write') continue
      let next = i + 1
      while (plan.forward[next]?.kind === 'write') next++
      expect(plan.forward[next]?.kind).toBe('leave')
    }
  })

  test('there is a checkpoint between the slots and between the U-Boots', () => {
    const at = (id: string): number => stepIndex(id)
    const reports = (from: number, to: number): number => plan.forward.slice(from + 1, to).filter((step) => step.kind === 'report').length
    expect(reports(at('boot-b'), at('system-a'))).toBeGreaterThanOrEqual(2)
    expect(reports(at('boot-a'), at('uboot-a'))).toBeGreaterThanOrEqual(2)
    expect(reports(at('uboot-a'), at('uboot-b'))).toBeGreaterThanOrEqual(3)
    expect(reports(at('uboot-b'), plan.forward.length)).toBeGreaterThanOrEqual(1)
  })

  test('uboot-b comes after the fit checkpoints and uboot-a before them, and the dry run comes first', () => {
    const ubootA = stepIndex('uboot-a')
    const ubootB = stepIndex('uboot-b')
    for (const id of ['fit-1', 'fit-2', 'fit-trial-a', 'fit-back-b', 'fit-3']) {
      expect(stepIndex(id)).toBeGreaterThan(ubootA)
      expect(stepIndex(id)).toBeLessThan(ubootB)
    }
    expect(stepIndex('dryrun')).toBeLessThan(ubootA)
    expect(plan.forward.filter((step) => step.volume?.startsWith('uboot_')).map((step) => step.volume)).toEqual(['uboot_a', 'uboot_b'])
    expect(plan.forward[stepIndex('fit-1')]?.expect?.fitRequired).toBe(true)
  })

  test('the slot writes go B first, then A, with the system before the boot image', () => {
    const order = writes.map(({ step }) => step.volume)
    expect(order).toEqual(['system_b', 'boot_b', 'cache', 'cache', 'system_a', 'boot_a', 'cache', 'uboot_a', 'uboot_b'])
  })

  test('a pair changes the two U-Boot steps and nothing else', () => {
    const [single, pair] = [stepsFor(false), stepsFor(true)]
    expect(single).toEqual(plan.forward)
    expect(pair.map(({ id, stage }) => [id, stage])).toEqual(single.map(({ id, stage }) => [id, stage]))
    expect(pair.filter((step, index) => step !== single[index]).map(({ id, kind }) => [id, kind])).toEqual([['uboot-a', 'write-pair'], ['uboot-b', 'verify-pair']])
    expect(pair.flatMap(writesOf).sort()).toEqual(single.flatMap(writesOf).sort())
    expect(stepAt(stepIndex('uboot-a'), true).volume).toBeUndefined()
  })

  test('what a pair leaves in the two copies', () => {
    const at = (id: string, pair: boolean): (string | undefined)[] => {
      const { volumes } = expectedAt(stepIndex(id), pair)
      return [volumes.uboot_a, volumes.uboot_b]
    }
    expect(at('attach-4', true)).toEqual(['old/uboot_a', 'old/uboot_b'])
    expect(at('uboot-a', true)).toEqual([undefined, undefined])
    for (const id of ['leave-4', 'attach-5', 'uboot-b', 'adopt']) expect(at(id, true)).toEqual(['new/uboot_a', 'new/uboot_b'])
    expect(at('uboot-a', false)).toEqual([undefined, 'old/uboot_b'])
    expect(at('attach-5', false)).toEqual(['new/uboot', 'old/uboot_b'])
    expect(at('adopt', false)).toEqual(['new/uboot', 'new/uboot'])
  })

  test('the rollback order', () => {
    expect(rollbackOrder('a').map(({ step }) => step)).toEqual([
      'uboot_a', 'uboot_b', 'system_b', 'boot_b', 'cache only b', 'system_a', 'boot_a', 'cache saved', 'userdata',
    ])
    expect(rollbackOrder('b').map(({ step }) => step)).toEqual([
      'uboot_a', 'uboot_b', 'system_a', 'boot_a', 'cache only a', 'system_b', 'boot_b', 'cache saved', 'userdata',
    ])
  })

  test('records are numbered above the present one and the rollback records far above', () => {
    expect(plan.records.first?.offset).toBe(1)
    expect(plan.records['b-only']?.offset).toBe(2)
    expect(plan.records.both?.offset).toBe(3)
    expect(plan.records['back-a']?.offset).toBeGreaterThan(100)
    expect(plan.records['back-b']?.offset).toBeGreaterThan(100)
  })

  test('the limits keep a command line inside the shell line', () => {
    expect(plan.limits.lineBytes).toBeLessThanOrEqual(512)
    expect(plan.limits.lineBytes).toBeLessThan(plan.limits.shellLineBytes)
    expect(plan.limits.shellLineBytes).toBeLessThanOrEqual(1024)
  })

  test('the anti-rollback version and the allowlists are set', () => {
    expect(plan.antiRollbackVersion).toBe(2)
    for (const sum of [...plan.flasherFits, ...plan.knownUboot]) expect(sum).toMatch(/^[0-9a-f]{64}$/)
    expect(plan.flasherFits.length).toBeGreaterThan(0)
  })

  test('the flash tool of this tree is the one that the plan accepts', () => {
    const tool = readFileSync(new URL('../../../tools/usb-flasher/opendot-flash.sh', import.meta.url))
    expect(plan.flashTools).toContain(createHash('sha256').update(tool).digest('hex'))
  })
})

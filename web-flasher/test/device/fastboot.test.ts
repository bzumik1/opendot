import { readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { bytesSource } from '../../src/core/store'
import { MockFastboot } from '../../testkit/device'
import { DiskStore } from '../../testkit/node'
import { stages } from './stages'

const { from, make } = stages('backup')

describe('the second copy and fastboot', () => {
  test('a second folder is filled and checked', async () => {
    const bench = from('backup')
    bench.second = new DiskStore(join(bench.root, 'second'))
    const engine = await bench.engine()
    await bench.drive(engine, 'copy')
    await engine.act({ type: 'step', at: 'forward/copy', input: {} })
    expect(readdirSync(join(bench.root, 'second/backup')).sort()).toEqual(readdirSync(join(bench.root, 'session/backup')).sort())
  })

  test('the flasher is loaded only as the known file and only into a fresh U-Boot', async () => {
    const bench = make()
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'fastboot' })
    await expect(engine.act({ type: 'boot' })).rejects.toMatchObject({ code: 'E_FILE' })
    const image = readFileSync(join(bench.base, 'flasher.itb'))
    const wrong = new Uint8Array(image)
    wrong[9000] = (wrong[9000] as number) ^ 1
    await expect(engine.putFile('flasher', bytesSource(wrong))).rejects.toMatchObject({ code: 'E_PACKAGE' })
    expect(engine.snapshot().flasher).toBe(false)
    writeFileSync(join(bench.store.root, 'flasher.itb'), wrong)
    await expect(engine.act({ type: 'boot' })).rejects.toMatchObject({ code: 'E_PACKAGE' })
    expect(bench.usb.image).toEqual([])
    await engine.putFile('flasher', bytesSource(new Uint8Array(image)))
    await engine.act({ type: 'boot' })
    expect(bench.usb.booted).toBe(true)
    expect(Buffer.concat(bench.usb.image).equals(image)).toBe(true)
    bench.usb = new MockFastboot()
    bench.usb.vars['opendot-ab'] = 'rec=1'
    await engine.act({ type: 'link', link: 'fastboot' })
    await expect(engine.act({ type: 'boot' })).rejects.toMatchObject({ code: 'E_POWER' })
    bench.usb = new MockFastboot()
    bench.usb.dropAt = 100000
    await engine.act({ type: 'link', link: 'fastboot' })
    await expect(engine.act({ type: 'boot' })).rejects.toBeDefined()
    expect(bench.usb.booted).toBe(false)
  })

  for (const [name, value] of [['product', 'other'], ['opendot-build', 'phase1'], ['opendot-el', '2']] as const) {
    test(`a device with another ${name} is refused`, async () => {
      const bench = make()
      bench.usb.vars[name] = value
      const engine = await bench.engine()
      await expect(engine.act({ type: 'link', link: 'fastboot' })).rejects.toMatchObject({ code: 'E_DEVICE' })
      expect(bench.usb.commands.every((line) => line.startsWith('getvar:'))).toBe(true)
    })
  }
})

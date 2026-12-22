import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { isOld, stages } from './stages'

const { from } = stages('attach-1', 'attach-4', 'attach-5')

describe('power cuts', () => {
  for (const [start, volume, at] of [
    ['attach-1', 'system_b', 'system-b'], ['attach-1', 'boot_b', 'boot-b'], ['attach-1', 'cache', 'record-first'],
    ['attach-4', 'uboot_a', 'uboot-a'], ['attach-5', 'uboot_b', 'uboot-b'],
  ] as const) {
    test(`during ${volume} the step is repeated`, async () => {
      const bench = from(start)
      bench.faults({ tear: { volume } })
      const engine = await bench.engine()
      await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_LINK' })
      expect(engine.snapshot().at).toBe(`forward/${at}`)
      expect(bench.torn(volume)).toBe(true)
      const again = await bench.engine()
      await bench.drive(again)
      expect(again.snapshot().at).toBe('forward/adopt')
    })

    test(`during ${volume} the way back still works`, async () => {
      const bench = from(start)
      bench.faults({ tear: { volume } })
      const engine = await bench.engine()
      await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_LINK' })
      const again = await bench.engine()
      await again.act({ type: 'rollback', at: `forward/${at}`, input: { phrase: 'GO BACK' } })
      expect(again.snapshot().started).toBe(true)
      await bench.goBack(again)
      expect(again.snapshot().rollback).toBe('done')
      isOld(bench)
    })
  }

  test.skipIf(process.env.OPENDOT_KIT_DIR !== undefined)('during provision the first saved settings stay the ones to go back to', async () => {
    const bench = from('attach-1')
    const before = bench.userdata()
    const saved = (): string => readFileSync(join(bench.store.root, 'presave/opendot.tar')).toString('hex')
    bench.faults({ provision: true })
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_LINK' })
    expect(engine.snapshot().at).toBe('forward/provision')
    expect(bench.userdata()).not.toEqual(before)
    const first = saved()
    const again = await bench.engine()
    await bench.drive(again, 'cold-a')
    expect(saved()).toBe(first)
    await bench.goBack(again)
    expect(bench.userdata()).toEqual(before)
    isOld(bench)
  })
})

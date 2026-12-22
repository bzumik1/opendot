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
      await bench.goBack(again)
      expect(again.snapshot().rollback).toBe('done')
      isOld(bench)
    })
  }
})

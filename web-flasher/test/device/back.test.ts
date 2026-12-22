import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { isOld, stages } from './stages'

const { from, make } = stages('attach-5', 'adopt')

describe('the way back', () => {
  test('restores every volume and the settings, U-Boot first', async () => {
    const bench = from('adopt')
    const engine = await bench.engine()
    await expect(engine.act({ type: 'rollback', at: 'forward/adopt', input: {} })).rejects.toMatchObject({ code: 'E_CONFIRM' })
    bench.power()
    await bench.goBack(engine)
    const steps = engine.snapshot().verified.filter((line) => line.startsWith('Way back: ')).map((line) => line.split(' ')[3])
    expect(steps).toEqual(['uboot_a', 'uboot_b', 'system_a', 'boot_a', 'cache', 'system_b', 'boot_b', 'cache', 'userdata/opendot'])
    isOld(bench)
    expect(bench.userdata()).toEqual(make().userdata())
    await expect(engine.act({ type: 'step', at: 'rollback/done', input: {} })).rejects.toMatchObject({ code: 'E_STATE' })
  })

  for (const volume of ['uboot_a', 'uboot_b', 'system_b', 'boot_a', 'cache']) {
    test(`goes on after a power cut during ${volume}`, async () => {
      const bench = from('adopt')
      bench.power()
      bench.faults({ tear: { volume } })
      const engine = await bench.engine()
      await expect(bench.goBack(engine)).rejects.toMatchObject({ code: 'E_LINK' })
      expect(bench.torn(volume)).toBe(true)
      const again = await bench.engine()
      expect(again.snapshot().mode).toBe('rollback')
      await bench.goBack(again)
      expect(again.snapshot().rollback).toBe('done')
      isOld(bench)
    })
  }

  test('both U-Boot copies broken is told as a case for help', async () => {
    const bench = from('attach-5')
    bench.power()
    const engine = await bench.engine()
    for (const [name, torn] of [['uboot_a', false], ['uboot_b', true]] as const) {
      const file = join(bench.base, 'vol', name)
      const data = readFileSync(file)
      data[5000] = (data[5000] as number) ^ 1
      writeFileSync(file, data)
      if (torn) writeFileSync(`${file}.torn`, '')
    }
    await expect(bench.goBack(engine)).rejects.toMatchObject({ code: 'E_UBOOT' })
  })
})

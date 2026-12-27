import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'
import { plan } from '../../src/core/plan'
import { Bench } from '../../testkit/node'
import { stages } from './stages'

const open: Bench[] = []

const unit = (kind: string): Bench => {
  const bench = new Bench()
  open.push(bench)
  bench.sim('remake', kind)
  return bench
}

afterEach(() => {
  for (const bench of open.splice(0)) bench.dispose()
})

const contents = (bench: Bench): string[] => plan.volumes.map(({ name }) => bench.volume(name).toString('base64'))

describe('the unit before the installation', () => {
  test('a stamped pair is named, backed up and never written', async () => {
    const bench = unit('stamped')
    const before = contents(bench)
    const engine = await bench.engine()
    await bench.drive(engine, 'backup')
    expect(engine.snapshot().stamped).toBe('reported')
    await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_STAMPED' })
    expect(engine.snapshot()).toMatchObject({ at: 'forward/extract', stamped: { label: '0.9.0', sequence: 11 }, canRollback: false })
    const again = await bench.engine()
    await expect(bench.drive(again)).rejects.toMatchObject({ code: 'E_STAMPED' })
    expect(contents(bench)).toEqual(before)
  })

  test('BL2 that begins with copy B is refused before anything is written', async () => {
    const bench = unit('copy-b')
    const before = contents(bench)
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_BL2' })
    expect(engine.snapshot()).toMatchObject({ at: 'forward/extract', stamped: null, canRollback: false })
    expect(contents(bench)).toEqual(before)
  })

  test('an unclear choice of BL2 is told and the start proves it', async () => {
    const bench = unit('no-choice')
    const engine = await bench.engine()
    await bench.drive(engine, 'copy')
    expect(engine.snapshot().first).toBe('unclear')
    expect(engine.snapshot().log.some((line) => line.includes('does not show for certain'))).toBe(true)
  })
})

describe('the choice of BL2 before U-Boot is written', () => {
  const { from } = stages('attach-4')

  test('misc that changed since the backup stops the write', async () => {
    const bench = from('attach-4')
    const engine = await bench.engine()
    expect(engine.snapshot().first).toBe('a')
    await bench.drive(engine, 'uboot-a')
    const path = join(bench.base, 'vol/misc')
    const misc = readFileSync(path)
    misc[0x366] = 0x9f
    writeFileSync(path, misc)
    await expect(engine.act({ type: 'step', at: 'forward/uboot-a', input: {} })).rejects.toThrow('No U-Boot was written')
    expect(engine.snapshot()).toMatchObject({ at: 'forward/uboot-a', started: false, canRollback: true })
    for (const name of ['uboot_a', 'uboot_b']) expect(bench.volume(name).equals(bench.original(name))).toBe(true)
  })
})

import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'
import { sha } from '../../src/core/bytes'
import type { Journal, Manifest } from '../../src/core/journal'
import { bytesSource } from '../../src/core/store'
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
  const { from } = stages('attach-1', 'attach-4')

  const swap = (bench: Bench): void => {
    const path = join(bench.base, 'vol/misc')
    const misc = readFileSync(path)
    misc[0x365] = 0x8e
    misc[0x366] = 0x8f
    writeFileSync(path, misc)
  }

  const older = (bench: Bench, begins: 'a' | 'b'): void => {
    const file = join(bench.store.root, 'session.json')
    const { first: _, barred: __, ...journal } = JSON.parse(readFileSync(file, 'utf8')) as Journal
    if (begins === 'b') {
      const list = join(bench.store.root, 'backup/manifest.json')
      const manifest = JSON.parse(readFileSync(list, 'utf8')) as Manifest
      const record = bench.original('misc').subarray(0x340, 0x368)
      let count = 0
      for (const part of manifest.parts.filter(({ mtd }) => mtd === plan.device.ubiMtd)) {
        const path = join(bench.store.root, `backup/mtd${part.mtd}/${String(part.index).padStart(4, '0')}`)
        const data = readFileSync(path)
        const at = data.indexOf(record)
        if (at < 0) continue
        count += 1
        data[at + 0x25] = 0x8e
        data[at + 0x26] = 0x8f
        writeFileSync(path, data)
        part.sha256 = sha(new Uint8Array(data))
      }
      expect(count).toBe(1)
      writeFileSync(list, JSON.stringify(manifest))
      swap(bench)
      journal.volumes.misc = sha(new Uint8Array(bench.volume('misc')))
    }
    writeFileSync(file, JSON.stringify(journal))
  }

  test('a session of an older version gets the choice from its backup', async () => {
    const bench = from('attach-1')
    older(bench, 'a')
    const engine = await bench.engine()
    expect(engine.snapshot().first).toBe(null)
    await bench.drive(engine, 'cold-a')
    expect(engine.snapshot()).toMatchObject({ first: 'a', barred: false })
    expect((await bench.engine()).snapshot().first).toBe('a')
  })

  test('a session of an older version on an Echo that begins with copy B opens no flash', async () => {
    const bench = from('attach-1')
    older(bench, 'b')
    const before = contents(bench)
    const engine = await bench.engine()
    for (let count = 0; count < 2; count++) await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_BL2' })
    expect(engine.snapshot()).toMatchObject({ at: 'forward/attach-1', first: 'b', barred: false, canRollback: false })
    expect(contents(bench)).toEqual(before)
  })

  test('a session of an older version that has written goes only back when the Echo begins with copy B', async () => {
    const bench = from('attach-4')
    older(bench, 'b')
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_COPY_B' })
    const again = await bench.engine()
    expect(again.snapshot()).toMatchObject({ at: 'forward/attach-4', barred: true, canRollback: true })
    await expect(bench.drive(again)).rejects.toMatchObject({ code: 'E_COPY_B' })
    for (const name of ['uboot_a', 'uboot_b']) expect(bench.volume(name).equals(bench.original(name))).toBe(true)
    await bench.goBack(again)
    expect(again.snapshot().rollback).toBe('done')
    for (const name of plan.writable) expect(bench.volume(name).equals(bench.original(name)), name).toBe(true)
  })

  test('misc that changed stops also the repeat of a write that was cut off', async () => {
    const bench = from('attach-4')
    const engine = await bench.engine()
    await bench.drive(engine, 'uboot-a')
    bench.faults({ tear: { volume: 'uboot_a' } })
    await expect(engine.act({ type: 'step', at: 'forward/uboot-a', input: {} })).rejects.toMatchObject({ code: 'E_LINK' })
    swap(bench)
    const starts = bench.starts()
    const again = await bench.engine()
    await expect(bench.drive(again)).rejects.toThrow('keep the power on')
    expect(again.snapshot()).toMatchObject({ at: 'forward/uboot-a', started: true, canRollback: true })
    expect(bench.starts()).toBe(starts)
    expect(bench.torn('uboot_a')).toBe(true)
    expect(bench.volume('uboot_b').equals(bench.original('uboot_b'))).toBe(true)
  })

  test('an image that is no known flasher does not replace the one of the session', async () => {
    const bench = from('attach-1')
    const path = join(bench.store.root, 'flasher.itb')
    const before = Buffer.from('the image of the session')
    writeFileSync(path, before)
    const engine = await bench.engine()
    await expect(engine.putFile('flasher', bytesSource(new Uint8Array(4096)))).rejects.toMatchObject({ code: 'E_PACKAGE' })
    expect(readFileSync(path).equals(before)).toBe(true)
    expect(engine.snapshot().flasher).toBe(true)
  })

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

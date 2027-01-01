import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'
import { crcRaw, sha } from '../../src/core/bytes'
import type { Engine } from '../../src/core/engine'
import type { Journal, Manifest } from '../../src/core/journal'
import { bytesSource } from '../../src/core/store'
import { plan } from '../../src/core/plan'
import { RAW_PEB } from '../../src/core/ubi'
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

const isOpen = (bench: Bench): boolean => existsSync(join(bench.base, 'root/sys/class/ubi/ubi0'))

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

const heldAt = (flash: Buffer, name: string): number => {
  const id = plan.volumes.find((volume) => volume.name === name)?.id
  return Array.from({ length: flash.length / RAW_PEB }, (_, peb) => peb * RAW_PEB).findIndex((at) =>
    flash.toString('latin1', at + 2048, at + 2052) === 'UBI!' && flash.readUInt32BE(at + 2056) === id && flash.readUInt32BE(at + 2060) === 0)
}

const newerCopy = (flash: Buffer, name: string): void => {
  const id = plan.volumes.find((volume) => volume.name === name)?.id ?? 0x7fffefff
  const blocks = Array.from({ length: flash.length / RAW_PEB }, (_, peb) => flash.subarray(peb * RAW_PEB, (peb + 1) * RAW_PEB))
  const held = blocks.find((block) => block.toString('latin1', 2048, 2052) === 'UBI!' && block.readUInt32BE(2056) === id && block.readUInt32BE(2060) === 0) as Buffer
  const free = blocks.find((block) => block.every((byte) => byte === 0xff)) as Buffer
  const page = plan.limits.page
  const last = (plan.limits.peb / page - 1) * (page + plan.limits.oob) + page - 1
  free.set(held)
  free[60] = (free[60] as number) ^ 1
  free.writeBigUInt64BE(1000000n, 2088)
  free.writeUInt32BE(crcRaw(free.subarray(2048, 2108)) >>> 0, 2108)
  free[last] = (free[last] as number) ^ 0xff
}

const refusal = (name: string) => ({ code: 'E_UNCERTAIN', message: expect.stringContaining(`what ${name} holds`) })
const unnamed = { code: 'E_UNCERTAIN', message: expect.stringMatching(/\(unnamed-data\)(?!.*may help)/) }

describe('a backup that is not certain', () => {
  for (const name of ['boot_a', 'misc', 'idme_nand', 'volume-table']) {
    test(`a newer copy of ${name} with a damaged erase header stops before the attach`, async () => {
      const bench = stages().make()
      const path = join(bench.base, 'root/dev/mtd7')
      const flash = readFileSync(path)
      newerCopy(flash, name)
      writeFileSync(path, flash)
      const before = contents(bench)
      bench.strike([])
      const engine = await bench.engine()
      await expect(bench.drive(engine)).rejects.toMatchObject(refusal(name))
      expect(engine.snapshot()).toMatchObject({ at: 'forward/extract', canRollback: false })
      expect(bench.struck('nand')).toBeGreaterThan(0)
      expect(bench.struck('flash attach')).toBe(0)
      expect(contents(bench)).toEqual(before)
    })
  }

  test('data without a volume header stops before the attach', async () => {
    const bench = stages().make()
    const path = join(bench.base, 'root/dev/mtd7')
    const flash = readFileSync(path)
    const at = heldAt(flash, 'system_a') * RAW_PEB + 2108
    flash[at] = (flash[at] as number) ^ 1
    writeFileSync(path, flash)
    const before = contents(bench)
    bench.strike([])
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject(unnamed)
    expect(engine.snapshot()).toMatchObject({ at: 'forward/extract', canRollback: false })
    expect(bench.struck('flash attach')).toBe(0)
    expect(contents(bench)).toEqual(before)
  })

  test('an unreadable first page of a saved volume stops before the attach', async () => {
    const bench = stages().make()
    const path = join(bench.base, 'root/dev/mtd7')
    const flash = readFileSync(path)
    const held = heldAt(flash, 'boot_a')
    flash.fill(0, held * RAW_PEB, held * RAW_PEB + plan.limits.page)
    writeFileSync(path, flash)
    bench.faults({ ecc: [[plan.device.ubiMtd, held * plan.limits.peb]] })
    bench.strike([])
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject(refusal('unread-block'))
    expect(bench.struck('flash attach')).toBe(0)
  })

  const { from } = stages('attach-1', 'attach-4')

  const savedBefore = (bench: Bench, name: string): void => {
    const list = join(bench.store.root, 'backup/manifest.json')
    const manifest = JSON.parse(readFileSync(list, 'utf8')) as Manifest
    const parts = manifest.parts.filter(({ mtd }) => mtd === plan.device.ubiMtd)
    const paths = parts.map((part) => join(bench.store.root, `backup/mtd${part.mtd}/${String(part.index).padStart(4, '0')}`))
    const pieces = paths.map((path) => readFileSync(path))
    const flash = Buffer.concat(pieces)
    newerCopy(flash, name)
    let start = 0
    parts.forEach((part, i) => {
      const data = flash.subarray(start, (start += (pieces[i] as Buffer).length))
      writeFileSync(paths[i] as string, data)
      part.sha256 = sha(new Uint8Array(data))
    })
    writeFileSync(list, JSON.stringify(manifest))
  }

  for (const attached of [false, true]) {
    test(`a session saved before this check${attached ? ' and marked as attached' : ''} does not attach, and can begin its backup again`, async () => {
      const bench = from('attach-1')
      savedBefore(bench, 'boot_a')
      const file = join(bench.store.root, 'session.json')
      writeFileSync(file, JSON.stringify({ ...(JSON.parse(readFileSync(file, 'utf8')) as Journal), attached }))
      const before = contents(bench)
      bench.strike([])
      const engine = await bench.engine()
      expect(engine.snapshot().canRollback).toBe(attached)
      for (let count = 0; count < 2; count++) await expect(bench.drive(engine)).rejects.toMatchObject(refusal('boot_a'))
      expect(engine.snapshot()).toMatchObject({ at: 'forward/attach-1', canRollback: false })
      expect(bench.struck('flash attach')).toBe(0)
      expect(contents(bench)).toEqual(before)
      bench.power()
      const again = await bench.engine()
      await expect(bench.drive(again)).rejects.toMatchObject({ code: 'E_AGAIN' })
      await bench.drive(again, 'cold-a')
      expect(again.snapshot().at).toBe('forward/cold-a')
      expect(bench.struck('flash attach')).toBeGreaterThan(0)
    })
  }

  const cutWhileOpen = async (bench: Bench): Promise<void> => {
    const last = join(bench.base, `root/dev/ubi0_${plan.volumes.at(-1)?.id}`)
    const openSerial = bench.openSerial.bind(bench)
    bench.openSerial = async () => {
      const port = await openSerial()
      return {
        ...port,
        send: (data) => {
          if (existsSync(last)) bench.dropAfter = bench.sent
          return port.send(data)
        },
      }
    }
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_LINK' })
    bench.openSerial = openSerial
    expect(isOpen(bench)).toBe(true)
    expect(engine.snapshot().at).toBe('forward/attach-1')
  }

  test('a flash opened just before the cable was lost is closed again when the backup is not certain', async () => {
    const bench = from('attach-1')
    const before = contents(bench)
    await cutWhileOpen(bench)
    savedBefore(bench, 'boot_a')
    const engine = await bench.engine()
    expect(engine.snapshot()).toMatchObject({ at: 'forward/attach-1', canRollback: true })
    for (let count = 0; count < 2; count++) {
      await expect(bench.drive(engine)).rejects.toMatchObject(refusal('boot_a'))
      expect(engine.snapshot()).toMatchObject({ at: 'forward/attach-1', canRollback: false })
      expect(isOpen(bench)).toBe(false)
    }
    expect(contents(bench)).toEqual(before)
    bench.power()
    const again = await bench.engine()
    await expect(bench.drive(again)).rejects.toMatchObject({ code: 'E_AGAIN' })
    await bench.drive(again, 'cold-a')
    expect(again.snapshot().at).toBe('forward/cold-a')
  })

  test('a flash opened just before the cable was lost is used on when the backup is certain', async () => {
    const bench = from('attach-1')
    await cutWhileOpen(bench)
    bench.strike([])
    const engine = await bench.engine()
    await bench.drive(engine, 'cold-a')
    expect(bench.struck('flash detach')).toBe(1)
    expect(engine.snapshot()).toMatchObject({ at: 'forward/cold-a', canRollback: true })
  })

  const saveJournal = (bench: Bench, change: Partial<Journal>): void => {
    const file = join(bench.store.root, 'session.json')
    writeFileSync(file, JSON.stringify({ ...(JSON.parse(readFileSync(file, 'utf8')) as Journal), ...change }))
  }

  const wayBack = (engine: Engine): Promise<unknown> => engine.act({ type: 'rollback', at: engine.snapshot().at, input: { phrase: 'GO BACK' } })

  const nothingWritten = (bench: Bench, before: string[]): void => {
    expect(bench.struck('flash rollback')).toBe(0)
    expect(bench.struck('flash write')).toBe(0)
    expect(contents(bench)).toEqual(before)
  }

  const uncertain = { code: 'E_UNCERTAIN' }

  const isOldAgain = (bench: Bench): void => {
    for (const name of plan.writable) expect(bench.volume(name).equals(bench.original(name)), name).toBe(true)
  }

  test('a way back is refused before it begins', async () => {
    const bench = from('attach-1')
    savedBefore(bench, 'boot_a')
    saveJournal(bench, { attached: true })
    const before = contents(bench)
    bench.strike([])
    const engine = await bench.engine()
    await expect(wayBack(engine)).rejects.toMatchObject(uncertain)
    expect(engine.snapshot()).toMatchObject({ at: 'forward/attach-1', rollback: null })
    await engine.act({ type: 'link', link: 'serial' })
    await expect(wayBack(engine)).rejects.toMatchObject(uncertain)
    expect(engine.snapshot()).toMatchObject({ at: 'forward/attach-1', rollback: null, canRollback: false })
    nothingWritten(bench, before)
  })

  test('a way back saved before its first write is judged too', async () => {
    const bench = from('attach-1')
    savedBefore(bench, 'boot_a')
    saveJournal(bench, { attached: true, mode: 'rollback', rollback: 'write' })
    const before = contents(bench)
    bench.strike([])
    const engine = await bench.engine()
    expect(engine.snapshot().at).toBe('rollback/write')
    await expect(bench.goBack(engine)).rejects.toMatchObject(uncertain)
    expect(engine.snapshot()).toMatchObject({ at: 'forward/attach-1', rollback: null, canRollback: false })
    expect(bench.struck('flash attach')).toBe(0)
    nothingWritten(bench, before)
  })

  test('a flash that could not be closed gives no way back either', async () => {
    const bench = from('attach-1')
    const before = contents(bench)
    await cutWhileOpen(bench)
    savedBefore(bench, 'boot_a')
    bench.faults({ detach: true })
    bench.strike([])
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_FLASH' })
    expect(isOpen(bench)).toBe(true)
    expect(engine.snapshot().canRollback).toBe(true)
    await expect(wayBack(engine)).rejects.toMatchObject(uncertain)
    expect(isOpen(bench)).toBe(false)
    expect(engine.snapshot().canRollback).toBe(false)
    nothingWritten(bench, before)
  })

  test('a way back from a certain backup still works at the first attach', async () => {
    const bench = from('attach-1')
    await cutWhileOpen(bench)
    const engine = await bench.engine()
    await bench.goBack(engine)
    expect(engine.snapshot().rollback).toBe('done')
    isOldAgain(bench)
  })

  test('a way back that has begun to write is finished', async () => {
    const bench = from('attach-1')
    await cutWhileOpen(bench)
    bench.faults({ tear: { volume: 'cache' } })
    await expect(bench.goBack(await bench.engine())).rejects.toMatchObject({ code: 'E_LINK' })
    expect(bench.torn('cache')).toBe(true)
    savedBefore(bench, 'boot_a')
    const again = await bench.engine()
    expect(again.snapshot().at).toBe('rollback/write')
    await bench.goBack(again)
    expect(again.snapshot().rollback).toBe('done')
    expect(bench.torn('cache')).toBe(false)
    isOldAgain(bench)
  })

  test('a way back that is repeated after its writes is not judged again', async () => {
    const bench = from('attach-1')
    await cutWhileOpen(bench)
    const engine = await bench.engine()
    await wayBack(engine)
    await engine.act({ type: 'link', link: 'serial' })
    await engine.act({ type: 'rollback', at: engine.snapshot().at, input: {} })
    savedBefore(bench, 'boot_a')
    const again = await bench.engine()
    expect(again.snapshot().at).toBe('rollback/check')
    await wayBack(again)
    await bench.goBack(again)
    expect(again.snapshot().rollback).toBe('done')
  })

  test('a barred session is free again', async () => {
    const bench = from('attach-1')
    savedBefore(bench, 'boot_a')
    saveJournal(bench, { attached: true, barred: true })
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_COPY_B' })
    await engine.act({ type: 'link', link: 'serial' })
    await expect(wayBack(engine)).rejects.toMatchObject(uncertain)
    expect(engine.snapshot().barred).toBe(false)
    await expect(bench.drive(engine)).rejects.toMatchObject(uncertain)
  })

  test('a choice of copy B in an uncertain backup does not bar the session', async () => {
    const bench = from('attach-1')
    savedBefore(bench, 'boot_a')
    saveJournal(bench, { attached: true, first: 'b' })
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject(uncertain)
    expect(engine.snapshot()).toMatchObject({ barred: false, canRollback: false })
  })

  test('an uncertain identity is not told as another Echo when the flash is open', async () => {
    const bench = from('attach-1')
    const before = contents(bench)
    await cutWhileOpen(bench)
    savedBefore(bench, 'idme_nand')
    const { volumes } = JSON.parse(readFileSync(join(bench.store.root, 'session.json'), 'utf8')) as Journal
    saveJournal(bench, { volumes: { ...volumes, idme_nand: '0'.repeat(64) } })
    bench.strike([])
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject(refusal('idme_nand'))
    expect(bench.struck('flash detach')).toBe(0)
    await expect(wayBack(engine)).rejects.toMatchObject(refusal('idme_nand'))
    nothingWritten(bench, before)
  })

  test('a session that has attached goes on and can go back', async () => {
    const bench = from('attach-4')
    savedBefore(bench, 'boot_a')
    bench.strike([])
    const engine = await bench.engine()
    await bench.drive(engine, 'leave-4')
    expect(bench.struck('flash attach')).toBeGreaterThan(0)
    bench.power()
    const again = await bench.engine()
    await bench.goBack(again)
    expect(again.snapshot().rollback).toBe('done')
    for (const name of plan.writable) expect(bench.volume(name).equals(bench.original(name)), name).toBe(true)
  })
})

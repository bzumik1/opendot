import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import type { Host } from '../../src/core/backend'
import { Engine } from '../../src/core/engine'
import type { Journal } from '../../src/core/journal'
import { capacity, plan } from '../../src/core/plan'
import { digestSource } from '../../src/core/store'
import { DiskStore, type Bench } from '../../testkit/node'
import { isOld, stages } from './stages'

const { from } = stages('copy', 'attach-1', 'attach-2', 'attach-4', 'adopt')

const flip = (file: string, at: number): void => {
  const data = readFileSync(file)
  data[at] = (data[at] as number) ^ 1
  writeFileSync(file, data)
}

const isOpen = (bench: Bench): boolean => existsSync(join(bench.base, 'root/sys/class/ubi/ubi0'))

const contents = (bench: Bench): string[] => plan.volumes.map(({ name }) => bench.volume(name).toString('hex'))

const edit = (bench: Bench, change: (journal: Journal) => void): void => {
  const file = join(bench.store.root, 'session.json')
  const journal = JSON.parse(readFileSync(file, 'utf8')) as Journal
  change(journal)
  writeFileSync(file, JSON.stringify(journal))
}

const host = (bench: Bench, over: Partial<Host>): Host => Object.create(bench, Object.fromEntries(Object.entries(over).map(([name, value]) => [name, { value }]))) as Host

const pulled = async (bench: Bench, at: string, engine: Engine): Promise<void> => {
  await engine.act({ type: 'link', link: 'serial' })
  bench.dropAfter = bench.sent + 400000
  await expect(engine.act({ type: 'step', at, input: {} })).rejects.toMatchObject({ code: 'E_LINK' })
  expect(isOpen(bench)).toBe(true)
}

describe('an Echo with its flash already open', () => {
  test('is refused in the installation when it is not the one of the session', async () => {
    const bench = from('attach-1')
    const engine = await bench.engine()
    await pulled(bench, 'forward/attach-1', engine)
    flip(join(bench.base, 'vol/idme_nand'), 700)
    const before = contents(bench)
    const again = await bench.engine()
    await again.act({ type: 'link', link: 'serial' })
    await expect(again.act({ type: 'step', at: again.snapshot().at, input: {} })).rejects.toMatchObject({ code: 'E_DEVICE' })
    expect(contents(bench)).toEqual(before)
  })

  test('is refused on the way back when it is not the one of the session', async () => {
    const bench = from('attach-1')
    await pulled(bench, 'forward/attach-1', await bench.engine())
    flip(join(bench.base, 'vol/idme_nand'), 700)
    const before = contents(bench)
    await expect(bench.goBack(await bench.engine())).rejects.toMatchObject({ code: 'E_DEVICE' })
    expect(contents(bench)).toEqual(before)
  })

  test('is refused by a session that never opened it', async () => {
    const bench = from('attach-1')
    await pulled(bench, 'forward/attach-1', await bench.engine())
    const journal = readFileSync(join(from('attach-1').store.root, 'session.json'))
    writeFileSync(join(bench.store.root, 'session.json'), journal)
    const other = await bench.engine()
    await other.act({ type: 'link', link: 'serial' })
    await expect(other.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_DEVICE' })
  })

  test('with a rollback under way is taken over only by its own session', async () => {
    const bench = from('adopt')
    const engine = await bench.engine()
    await engine.act({ type: 'rollback', at: 'forward/adopt', input: { phrase: 'GO BACK' } })
    await engine.act({ type: 'link', link: 'serial' })
    bench.dropAfter = bench.sent + 3000000
    await expect(engine.act({ type: 'rollback', at: 'rollback/write', input: {} })).rejects.toMatchObject({ code: 'E_LINK' })
    edit(bench, (journal) => {
      journal.mode = 'forward'
      journal.rollback = null
      journal.started = false
    })
    const idme = join(bench.base, 'vol/idme_nand')
    flip(idme, 700)
    const wrong = await bench.engine()
    await expect(wrong.act({ type: 'link', link: 'serial' })).rejects.toMatchObject({ code: 'E_DEVICE' })
    expect(wrong.snapshot()).toMatchObject({ mode: 'forward', link: 'none' })
    flip(idme, 700)
    const right = await bench.engine()
    await right.act({ type: 'link', link: 'serial' })
    expect(right.snapshot()).toMatchObject({ mode: 'rollback', rollback: 'write', started: true })
    await bench.goBack(right)
    isOld(bench)
  })
})

describe('files of the way back', () => {
  test('a changed old U-Boot stops the way back before the first write', async () => {
    const bench = from('adopt')
    flip(join(bench.store.root, 'old/uboot_a'), 5000)
    const before = contents(bench)
    await expect(bench.goBack(await bench.engine())).rejects.toMatchObject({ code: 'E_BACKUP' })
    expect(isOpen(bench)).toBe(false)
    expect(contents(bench)).toEqual(before)
  })

  test('an unknown U-Boot is not written even when the session file names it', async () => {
    const bench = from('adopt')
    const file = join(bench.store.root, 'old/uboot_a')
    writeFileSync(file, Buffer.alloc(readFileSync(file).length, 7))
    const source = await bench.store.open('old/uboot_a')
    const forged = await digestSource(source as NonNullable<typeof source>, capacity('uboot_a'))
    edit(bench, (journal) => Object.assign(journal.files['old/uboot_a'] as object, forged))
    const before = contents(bench)
    await expect(bench.goBack(await bench.engine())).rejects.toMatchObject({ code: 'E_PACKAGE' })
    expect(contents(bench)).toEqual(before)
  })

  test('changed saved settings stop every later write', async () => {
    const bench = from('attach-2')
    flip(join(bench.store.root, 'presave/opendot.tar'), 600)
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-2', input: {} })).rejects.toMatchObject({ code: 'E_BACKUP' })
    expect(isOpen(bench)).toBe(false)
  })

  test('the way back can be run again when the old software does not start', async () => {
    const bench = from('adopt')
    const engine = await bench.engine()
    await engine.act({ type: 'rollback', at: 'forward/adopt', input: { phrase: 'GO BACK' } })
    await engine.act({ type: 'link', link: 'serial' })
    await engine.act({ type: 'rollback', at: 'rollback/write', input: {} })
    expect(engine.snapshot()).toMatchObject({ at: 'rollback/check', started: false })
    await engine.act({ type: 'rollback', at: 'rollback/check', input: { phrase: 'GO BACK' } })
    expect(engine.snapshot().at).toBe('rollback/write')
    await bench.goBack(engine)
    expect(engine.snapshot().rollback).toBe('done')
    expect(engine.snapshot().verified.filter((line) => line.startsWith('Way back: '))).toHaveLength(9)
    isOld(bench)
  })

  test('the second folder alone brings the old software back', async () => {
    const bench = from('copy')
    bench.second = new DiskStore(join(bench.root, 'second'))
    const engine = await bench.engine()
    await engine.act({ type: 'step', at: 'forward/copy', input: {} })
    await bench.drive(engine)
    const second = await Engine.open(host(bench, { store: bench.second, second: null }), bench.tuning())
    expect(second.snapshot()).toMatchObject({ at: 'forward/adopt', canRollback: true })
    await bench.goBack(second)
    expect(second.snapshot().rollback).toBe('done')
    isOld(bench)
  })
})

describe('the session file', () => {
  test('must be safe before the flash is opened and before the keys are written', async () => {
    const bench = from('attach-1')
    const before = bench.userdata()
    const open = (allowed: number): Promise<Engine> => {
      let left = allowed
      return Engine.open(host(bench, { seal: () => left-- > 0 }), bench.tuning())
    }
    const first = await open(0)
    await first.act({ type: 'link', link: 'serial' })
    await expect(first.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_CONFIRM' })
    expect(isOpen(bench)).toBe(false)
    expect(first.snapshot()).toMatchObject({ at: 'forward/attach-1', canRollback: true })
    await first.act({ type: 'unlink' })
    const later = await open(2)
    await later.act({ type: 'link', link: 'serial' })
    await expect(later.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_CONFIRM' })
    expect(later.snapshot().at).toBe('forward/provision')
    expect(bench.userdata()).toEqual(before)
    await later.act({ type: 'unlink' })
    await bench.drive(await bench.engine(), 'cold-a')
  })
})

describe('a repeated backup', () => {
  test('of another Echo leaves the first backup alone', async () => {
    const bench = from('attach-1')
    const { idmePeb } = JSON.parse(readFileSync(join(bench.store.root, 'session.json'), 'utf8')) as Journal
    bench.power()
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_AGAIN' })
    const part = join(bench.store.root, 'backup/mtd7/0000')
    const before = readFileSync(part)
    const flash = join(bench.base, 'root/dev/mtd7')
    const data = readFileSync(flash)
    data.fill(0x33, (idmePeb as number) * 278528 + 5000, (idmePeb as number) * 278528 + 9000)
    writeFileSync(flash, data)
    await expect(engine.act({ type: 'step', at: 'forward/backup', input: {} })).rejects.toMatchObject({ code: 'E_DEVICE' })
    expect(readFileSync(part).equals(before)).toBe(true)
    expect(engine.snapshot().at).toBe('forward/backup')
  })
})

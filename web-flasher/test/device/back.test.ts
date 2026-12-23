import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { sha, utf8 } from '../../src/core/bytes'
import { Engine } from '../../src/core/engine'
import type { Journal } from '../../src/core/journal'
import { LEFT } from '../../src/core/plan'
import type { Bench } from '../../testkit/node'
import { doneSteps, orderOf } from '../../src/ui/rollback'
import { downloading } from './downloads'
import { isOld, stages } from './stages'

const { from, make } = stages('attach-1', 'attach-2', 'attach-5', 'adopt')

const OTHER = 'the settings of another moment'

const BASELINE = 'userdata/opendot.before.tar'

const edit = (bench: Bench, change: (journal: Journal) => void): void => {
  const file = join(bench.store.root, 'session.json')
  const journal = JSON.parse(readFileSync(file, 'utf8')) as Journal
  change(journal)
  writeFileSync(file, JSON.stringify(journal))
}

const order = (engine: Engine): (string | undefined)[] =>
  engine.snapshot().verified.filter((line) => line.startsWith('Way back: ')).map((line) => line.split(' ')[3])

const savedOther = (bench: Bench): void => {
  const other = utf8(OTHER)
  writeFileSync(join(bench.store.root, 'presave/opendot.tar'), other)
  edit(bench, (journal) => {
    const entry = { bytes: other.length, sha256: sha(other) }
    Object.assign(journal.presave as object, entry)
    Object.assign(journal.files['presave/opendot.tar'] as object, entry)
  })
}

describe('the first backup of the settings on the Echo', () => {
  test('of an earlier session is the one that is saved and brought back', async () => {
    const bench = from('attach-1')
    const first = bench.userdata()
    const user = join(bench.base, 'userdata')
    execFileSync('tar', ['-C', user, '-cf', join(bench.base, BASELINE), 'opendot'])
    writeFileSync(join(user, 'opendot/name'), 'left over')
    const baseline = readFileSync(join(bench.base, BASELINE))
    const engine = await bench.engine()
    await bench.drive(engine, 'cold-a')
    expect(readFileSync(join(bench.store.root, 'presave/opendot.tar')).equals(baseline)).toBe(true)
    expect(readFileSync(join(bench.base, BASELINE)).equals(baseline)).toBe(true)
    await bench.goBack(engine)
    expect(bench.userdata()).toEqual(first)
    isOld(bench)
  })

  test('is brought back even when the session holds another one', async () => {
    const bench = from('attach-2')
    savedOther(bench)
    const engine = await bench.engine()
    await bench.goBack(engine)
    expect(bench.userdata()).toEqual(make().userdata())
    isOld(bench)
  })

  test('is missing when the keys were never written, and nothing is changed then', async () => {
    const bench = from('attach-2')
    edit(bench, (journal) => {
      journal.provision = 'started'
    })
    rmSync(join(bench.base, BASELINE))
    const before = bench.userdata()
    const engine = await bench.engine()
    await bench.goBack(engine)
    expect(engine.snapshot().log.join('\n')).toContain('holds no first backup')
    expect(bench.userdata()).toEqual(before)
    isOld(bench)
  })

  test('that differs from the saved one is kept in the session before it is used up on the Echo', async () => {
    const bench = from('attach-2')
    savedOther(bench)
    const held = readFileSync(join(bench.base, BASELINE))
    bench.faults({ restored: true })
    await expect(bench.goBack(await bench.engine())).rejects.toMatchObject({ code: 'E_LINK' })
    expect(existsSync(join(bench.base, BASELINE))).toBe(false)
    expect(readFileSync(join(bench.store.root, 'presave/first.tar')).equals(held)).toBe(true)
    expect(readFileSync(join(bench.store.root, 'presave/opendot.tar'), 'utf8')).toBe(OTHER)
    const again = await bench.engine()
    await bench.goBack(again)
    expect(again.snapshot().verified.at(-1)).toContain('VERIFIED userdata/opendot restored')
    expect(bench.userdata()).toEqual(make().userdata())
    isOld(bench)
  })

  test('that differs is on the disk of a browser that downloads before it is used up on the Echo', async () => {
    const bench = from('attach-2')
    savedOther(bench)
    const held = readFileSync(join(bench.base, BASELINE))
    const { host, chosen, again } = await downloading(bench)
    const engine = await Engine.open(host, bench.tuning())
    bench.faults({ restored: true })
    let code = 'E_CONFIRM'
    for (let turn = 0; turn < 6 && code === 'E_CONFIRM'; turn++) {
      await again()
      code = await bench.goBack(engine).then(() => 'done', (error: { code: string }) => error.code)
      expect(existsSync(join(bench.base, BASELINE))).toBe(code === 'E_CONFIRM')
    }
    expect(code).toBe('E_LINK')
    expect(Buffer.from(await (chosen.get('opendot--presave--first.tar') as File).arrayBuffer()).equals(held)).toBe(true)
    const journal = JSON.parse(await (chosen.get('opendot--session.json') as File).text()) as Journal
    expect(journal.files['presave/first.tar']?.sha256).toBe(sha(held))
  })

  test('that is missing after the keys were written leaves the settings, says so, and the way back ends', async () => {
    const bench = from('attach-2')
    rmSync(join(bench.base, BASELINE))
    const before = bench.userdata()
    const engine = await bench.engine()
    await bench.goBack(engine)
    expect(engine.snapshot().rollback).toBe('done')
    expect(engine.snapshot().verified.at(-1)).toBe(`Way back: ${LEFT}`)
    expect(bench.userdata()).toEqual(before)
    isOld(bench)
  })
})

describe('the way back', () => {
  test('restores every volume and the settings, U-Boot first', async () => {
    const bench = from('adopt')
    const engine = await bench.engine()
    await expect(engine.act({ type: 'rollback', at: 'forward/adopt', input: {} })).rejects.toMatchObject({ code: 'E_CONFIRM' })
    bench.power()
    await bench.goBack(engine)
    expect(order(engine)).toEqual(['uboot_a', 'uboot_b', 'system_a', 'boot_a', 'cache', 'system_b', 'boot_b', 'cache', 'userdata/opendot'])
    isOld(bench)
    expect(bench.userdata()).toEqual(make().userdata())
    expect(existsSync(join(bench.base, BASELINE))).toBe(false)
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
      expect(order(again).slice(0, 2)).toEqual(volume === 'uboot_b' ? ['uboot_b', 'uboot_a'] : ['uboot_a', 'uboot_b'])
      isOld(bench)
    })
  }

  for (const [name, torn, first] of [
    ['uboot_b is torn and uboot_a is whole', 'uboot_b', 'uboot_b'],
    ['uboot_a is torn', 'uboot_a', 'uboot_a'],
  ] as const) {
    test(`begins with the copy that does not start: ${name}`, async () => {
      const bench = from('attach-5')
      bench.power()
      writeFileSync(join(bench.base, 'vol', `${torn}.torn`), '')
      const engine = await bench.engine()
      await bench.goBack(engine)
      const { verified, rollback } = engine.snapshot()
      expect(rollback).toBe('done')
      expect(verified.find((line) => line.startsWith('Way back: VERIFIED uboot_'))).toContain(first)
      expect(doneSteps(verified, orderOf(verified))).toBe(9)
      isOld(bench)
    })
  }

  test('both U-Boot copies broken are written again, uboot_a first', async () => {
    const bench = from('attach-5')
    bench.power()
    for (const name of ['uboot_a', 'uboot_b']) writeFileSync(join(bench.base, 'vol', `${name}.torn`), '')
    const engine = await bench.engine()
    await bench.goBack(engine)
    expect(engine.snapshot().verified.find((line) => line.startsWith('Way back: VERIFIED uboot_'))).toContain('uboot_a')
    isOld(bench)
  })
})

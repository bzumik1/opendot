import { copyFileSync, cpSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { sha } from '../../src/core/bytes'
import { plan } from '../../src/core/plan'
import { bytesSource } from '../../src/core/store'
import type { Engine } from '../../src/core/engine'
import type { Bench } from '../../testkit/node'
import { doneSteps, orderOf } from '../../src/ui/rollback'
import { isOld, pairStages, written } from './stages'

const { make, from } = pairStages('package', 'attach-1', 'attach-4', 'fit-1', 'attach-5', 'adopt')

const file = (bench: Bench, name: string): Buffer => readFileSync(join(bench.base, name))

const isPair = (bench: Bench): void => {
  for (const name of ['uboot_a', 'uboot_b']) {
    const image = file(bench, `${name}.fit`)
    expect(bench.torn(name)).toBe(false)
    expect(bench.volume(name).subarray(0, image.length).equals(image), name).toBe(true)
  }
}

const firstOfWayBack = (verified: string[]): string | undefined => verified.find((line) => line.startsWith('Way back: VERIFIED uboot_'))?.split(' ')[3]

describe('an installation with a stamped pair', () => {
  test('writes both copies in one step and checks them once more at the end', async () => {
    const bench = make()
    const engine = await bench.engine()
    await bench.drive(engine)
    const { verified, at, pair } = engine.snapshot()
    expect(at).toBe('forward/adopt')
    expect(pair).toBe(true)
    expect(written(verified)).toEqual(['system_b', 'boot_b', 'cache', 'cache', 'system_a', 'boot_a', 'cache', 'PAIR', 'PAIR'])
    expect(verified.find((line) => line.startsWith('VERIFIED PAIR'))).toBe(
      `VERIFIED PAIR uboot_a ${sha(new Uint8Array(file(bench, 'uboot_a.fit')))} uboot_b ${sha(new Uint8Array(file(bench, 'uboot_b.fit')))}, one build for both slots`,
    )
    isPair(bench)
    expect(bench.longest).toBeLessThan(1024)
    for (const { name } of plan.volumes.filter((volume) => !plan.writable.includes(volume.name))) expect(bench.volume(name).equals(bench.original(name)), name).toBe(true)
  })

  test.runIf(process.env.OPENDOT_EXPORT)('leaves a session that the companion can open', async () => {
    const bench = from('attach-5')
    await bench.drive(await bench.engine(), 'uboot-b')
    const target = join(process.env.OPENDOT_EXPORT as string, 'pair')
    cpSync(join(bench.root, 'session'), join(target, 'session'), { recursive: true })
    copyFileSync(join(bench.base, 'plan.json'), join(target, 'plan.json'))
  })

  test('goes on from session.json before every action', async () => {
    const bench = from('attach-4')
    for (const id of ['uboot-a', 'fit-1', 'fit-2', 'attach-5', 'uboot-b', 'adopt']) await bench.drive(await bench.engine(), id)
    expect((await bench.engine()).snapshot().at).toBe('forward/adopt')
    isPair(bench)
  })

  test('goes on with a pair that was chosen before new releases had to name linux', async () => {
    const bench = from('attach-4')
    const path = join(bench.store.root, 'session.json')
    let session = readFileSync(path, 'utf8')
    for (const slot of ['a', 'b']) {
      const old = file(bench, `installed_${slot}.fit`)
      const sum = sha(new Uint8Array(file(bench, `uboot_${slot}.fit`)))
      expect(session).toContain(sum)
      session = session.replaceAll(sum, sha(new Uint8Array(old)))
      writeFileSync(join(bench.store.root, `package/uboot_${slot}`), old)
    }
    writeFileSync(path, session)
    await bench.drive(await bench.engine())
    expect((await bench.engine()).snapshot().at).toBe('forward/adopt')
    for (const slot of ['a', 'b']) {
      const old = file(bench, `installed_${slot}.fit`)
      expect(bench.volume(`uboot_${slot}`).subarray(0, old.length).equals(old)).toBe(true)
    }
  })

  test('refuses files that are no pair before anything is written', async () => {
    const bench = from('package')
    const engine = await bench.engine()
    await bench.files(engine)
    const [versionA, versionB] = bench.versions()
    const { ubootShaA, ubootShaB } = bench.ubootSums()
    const act = (input: object): Promise<unknown> => engine.act({ type: 'step', at: 'forward/package', input: { versionA, versionB, ...input } })
    await expect(act({ ubootShaA })).rejects.toMatchObject({ code: 'E_PACKAGE' })
    await expect(act({ ubootShaA, ubootShaB, ubootSha: ubootShaA })).rejects.toMatchObject({ code: 'E_PACKAGE' })
    await expect(act({ ubootShaA: ubootShaB, ubootShaB: ubootShaA })).rejects.toMatchObject({ code: 'E_PACKAGE' })
    const other = new Uint8Array(file(bench, 'uboot_other.fit'))
    await engine.putFile('uboot_b', bytesSource(other))
    await expect(act({ ubootShaA, ubootShaB: sha(other) })).rejects.toThrow('no pair')
    await engine.putFile('uboot', bytesSource(new Uint8Array(file(bench, 'uboot_a.fit'))))
    await expect(act({ ubootSha: ubootShaA })).rejects.toThrow('one half of a stamped pair')
    expect(engine.snapshot().at).toBe('forward/package')
  })

  test('refuses a file that changed on the disk after the check', async () => {
    const bench = from('attach-4')
    copyFileSync(join(bench.base, 'uboot_other.fit'), join(bench.store.root, 'package/uboot_b'))
    const engine = await bench.engine()
    await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_FILE' })
    expect(engine.snapshot().at).toBe('forward/uboot-a')
    for (const name of ['uboot_a', 'uboot_b']) expect(bench.volume(name).equals(bench.original(name))).toBe(true)
  })

  test.each([
    ['the answer after the cold start must name copy A', false],
    ['an answer that names copy B leaves only the way back', true],
  ])('%s', async (_, later) => {
    const bench = from('fit-1')
    const engine = await bench.engine()
    const right = bench.report(engine)
    const forged = async (uboot: string): Promise<string> => {
      const body = right.replace(/^OPENDOT-REPORT 1 /, '').replace(/ sum=.*/s, '').replace(/uboot=\S+/, `uboot=${uboot}`)
      return `OPENDOT-REPORT 1 ${body} sum=${sha(new TextEncoder().encode(body)).slice(0, 8)}`
    }
    const { pair } = (JSON.parse(readFileSync(join(bench.store.root, 'session.json'), 'utf8')) as { package: { pair: { a: { id: string }; b: { id: string } } } }).package
    const coded = (id: string): string => `${Buffer.from(id).toString('hex')}00`
    expect(right).toContain(` uboot=${coded(pair.a.id)} `)
    const act = (report: string): Promise<unknown> => engine.act({ type: 'step', at: 'forward/fit-1', input: { report, cut: true } })
    await expect(act(await forged('none'))).rejects.toThrow('another U-Boot')
    expect(engine.snapshot().barred).toBe(false)
    if (!later) {
      await act(right)
      expect(engine.snapshot().at).toBe('forward/fit-2')
      return
    }
    const create = bench.store.create.bind(bench.store)
    bench.store.create = async () => {
      throw new Error('the disk is full')
    }
    await expect(act(await forged(coded(pair.b.id)))).rejects.toThrow(/copy A does not start.*could not be saved/)
    expect(engine.snapshot()).toMatchObject({ at: 'forward/fit-1', barred: true })
    await expect(act(right)).rejects.toThrow(/copy A does not start.*could not be saved/)
    expect((JSON.parse(readFileSync(join(bench.store.root, 'session.json'), 'utf8')) as { barred: boolean }).barred).toBe(false)
    bench.store.create = create
    await expect(act(right)).rejects.toThrow(/Use the way back\.$/)
    const again = await bench.engine()
    expect(again.snapshot()).toMatchObject({ at: 'forward/fit-1', barred: true, canRollback: true })
    await expect(again.act({ type: 'step', at: 'forward/fit-1', input: { report: right, cut: true } })).rejects.toMatchObject({ code: 'E_COPY_B' })
    await bench.goBack(again)
    expect(again.snapshot().rollback).toBe('done')
    isOld(bench)
  })
})

const cutInside = async (bench: Bench, engine: Engine, volume: 'uboot_a' | 'uboot_b'): Promise<void> => {
  const starts = bench.starts()
  bench.faults({ tear: { volume } })
  await expect(bench.drive(engine)).rejects.toMatchObject({ code: 'E_LINK' })
  expect(readFileSync(join(bench.base, 'faults.json'), 'utf8')).toBe('{}')
  expect(bench.starts()).toBe(starts + 1)
  expect(engine.snapshot()).toMatchObject({ at: 'forward/uboot-a', started: true, link: 'none' })
  expect(written(engine.snapshot().verified)).not.toContain('PAIR')
  expect(['uboot_a', 'uboot_b'].filter((name) => bench.torn(name))).toEqual([volume])
  const image = file(bench, `${volume}.fit`)
  const left = bench.half(volume)
  expect(left.subarray(0, image.length / 2).equals(image.subarray(0, image.length / 2))).toBe(true)
  expect(left.subarray(image.length / 2).every((byte) => byte === 0xff)).toBe(true)
  if (volume === 'uboot_a') expect(bench.volume('uboot_b').equals(bench.original('uboot_b'))).toBe(true)
  else expect(bench.volume('uboot_a').equals(file(bench, 'uboot_a.fit'))).toBe(true)
}

describe('a power cut while the pair is written', () => {
  for (const volume of ['uboot_a', 'uboot_b'] as const) {
    test(`during ${volume}: the step is repeated`, async () => {
      const bench = from('attach-4')
      await cutInside(bench, await bench.engine(), volume)
      const again = await bench.engine()
      expect(again.snapshot().started).toBe(true)
      await bench.drive(again)
      expect(again.snapshot().at).toBe('forward/adopt')
      isPair(bench)
    })

    test(`during ${volume}: the way back begins with the copy that is not whole`, async () => {
      const bench = from('attach-4')
      await cutInside(bench, await bench.engine(), volume)
      const again = await bench.engine()
      await bench.goBack(again)
      const { verified, rollback } = again.snapshot()
      expect(rollback).toBe('done')
      expect(firstOfWayBack(verified)).toBe(volume)
      expect(doneSteps(verified, orderOf(verified))).toBe(9)
      isOld(bench)
    })
  }

  test('between the two copies: both ways are open', async () => {
    for (const back of [false, true]) {
      const bench = from('attach-4')
      const image = file(bench, 'uboot_a.fit')
      const engine = await bench.engine()
      await bench.drive(engine, 'uboot-a')
      const volume = file(bench, 'vol/uboot_a')
      writeFileSync(join(bench.base, 'vol/uboot_a'), Buffer.concat([image, Buffer.alloc(volume.length - image.length, 0xff)]))
      const journal = join(bench.store.root, 'session.json')
      const saved = JSON.parse(readFileSync(journal, 'utf8')) as { started: boolean }
      expect(engine.snapshot().at).toBe('forward/uboot-a')
      writeFileSync(journal, JSON.stringify({ ...saved, started: true }))
      const again = await bench.engine()
      if (back) {
        await bench.goBack(again)
        isOld(bench)
      } else {
        await bench.drive(again)
        isPair(bench)
      }
    }
  })
})

describe('the way back from a stamped pair', () => {
  test('brings the whole old state back', async () => {
    for (const start of ['fit-1', 'attach-5', 'adopt'] as const) {
      const bench = from(start)
      bench.power()
      const engine = await bench.engine()
      await bench.goBack(engine)
      expect(engine.snapshot().rollback).toBe('done')
      expect(firstOfWayBack(engine.snapshot().verified)).toBe('uboot_a')
      isOld(bench)
      expect(bench.userdata()).toEqual(make().userdata())
    }
  })

  test('a pair that was changed on the Echo is refused at the last check', async () => {
    const bench = from('attach-5')
    const engine = await bench.engine()
    await bench.drive(engine, 'uboot-b')
    const path = join(bench.base, 'vol/uboot_b')
    const data = readFileSync(path)
    data[5000] = (data[5000] as number) ^ 1
    writeFileSync(path, data)
    await expect(engine.act({ type: 'step', at: 'forward/uboot-b', input: {} })).rejects.toMatchObject({ code: 'E_FLASH' })
    expect(engine.snapshot().at).toBe('forward/uboot-b')
  })
})

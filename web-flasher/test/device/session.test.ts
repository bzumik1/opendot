import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { Engine } from '../../src/core/engine'
import type { Journal, Manifest } from '../../src/core/journal'
import { capacity, plan } from '../../src/core/plan'
import { digestSource, type Store } from '../../src/core/store'
import { DiskStore, type Bench } from '../../testkit/node'
import { downloading, host } from './downloads'
import { isOld, stages } from './stages'

const { make, from } = stages('backup', 'copy', 'attach-1', 'attach-2', 'attach-4', 'adopt')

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

describe('the second folder', () => {
  const paired = async (): Promise<{ bench: Bench; second: DiskStore }> => {
    const bench = from('copy')
    const second = new DiskStore(join(bench.root, 'second'))
    bench.second = second
    const engine = await bench.engine()
    await engine.act({ type: 'step', at: 'forward/copy', input: {} })
    await bench.drive(engine, 'attach-1')
    bench.second = null
    return { bench, second }
  }
  const revision = (store: DiskStore): number => (JSON.parse(readFileSync(join(store.root, 'session.json'), 'utf8')) as Journal).revision
  const equal = (bench: Bench, second: DiskStore, path: string): boolean =>
    readFileSync(join(bench.store.root, path)).equals(readFileSync(join(second.root, path)))

  test('that is gone after a reload stops the installation before the flash is opened', async () => {
    const { bench, second } = await paired()
    rmSync(join(second.root, 'package/uboot'))
    const engine = await bench.engine()
    expect(engine.snapshot().mirror).toBe('lost')
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_COPY' })
    expect(isOpen(bench)).toBe(false)
    bench.second = second
    await engine.pair()
    expect(engine.snapshot().mirror).toBe('kept')
    expect(equal(bench, second, 'package/uboot')).toBe(true)
    await engine.act({ type: 'step', at: 'forward/attach-1', input: {} })
    for (const path of ['session.json', 'presave/opendot.tar']) expect(equal(bench, second, path), path).toBe(true)
  })

  test('that lost files gets them again from the first when it is chosen', async () => {
    const { bench, second } = await paired()
    const [gone, cut, old] = ['backup/mtd7/0001', 'backup/mtd0/0000', 'old/uboot_a']
    rmSync(join(second.root, gone))
    writeFileSync(join(second.root, cut), readFileSync(join(second.root, cut)).subarray(0, 1000))
    rmSync(join(second.root, old))
    const sums = 'backup/SHA256SUMS'
    writeFileSync(join(second.root, sums), readFileSync(join(second.root, sums)).subarray(0, 100))
    const engine = await bench.engine()
    bench.second = second
    await engine.pair()
    expect(engine.snapshot().mirror).toBe('kept')
    for (const path of [gone, cut, old, sums]) expect(equal(bench, second, path), path).toBe(true)
    expect(engine.snapshot().log.join('\n')).toContain('3 files were missing')
  })

  test('that lost a file the first has no whole copy of is not taken', async () => {
    const { bench, second } = await paired()
    rmSync(join(second.root, 'backup/mtd7/0001'))
    flip(join(bench.store.root, 'backup/mtd7/0001'), 900)
    bench.second = second
    const engine = await bench.engine()
    expect(engine.snapshot().mirror).toBe('lost')
    await expect(engine.pair()).rejects.toMatchObject({ code: 'E_COPY' })
    expect(engine.snapshot().mirror).toBe('lost')
    expect(existsSync(join(second.root, 'backup/mtd7/0001'))).toBe(false)
  })

  test('is taken up again by itself when the program starts with it', async () => {
    const { bench, second } = await paired()
    rmSync(join(second.root, 'package/uboot'))
    bench.second = second
    const engine = await bench.engine()
    expect(engine.snapshot().mirror).toBe('kept')
    expect(equal(bench, second, 'package/uboot')).toBe(true)
  })

  test('can be given up in words', async () => {
    const { bench, second } = await paired()
    const before = revision(second)
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await engine.act({ type: 'step', at: 'forward/attach-1', input: { phrase: 'ONE COPY' } })
    expect(engine.snapshot()).toMatchObject({ at: 'forward/cold-a', mirror: 'none' })
    expect(revision(second)).toBe(before)
  })

  test('can be given up without a connection and without a step', async () => {
    const { bench, second } = await paired()
    const before = revision(second)
    const engine = await bench.engine()
    const decline = (at: string, phrase: string): Promise<unknown> => engine.act({ type: 'decline', at, phrase })
    await expect(decline('forward/attach-1', 'one copy')).rejects.toMatchObject({ code: 'E_CONFIRM' })
    await expect(decline('forward/copy', 'ONE COPY')).rejects.toMatchObject({ code: 'E_STATE' })
    expect(engine.snapshot().mirror).toBe('lost')
    await decline('forward/attach-1', 'ONE COPY')
    expect(engine.snapshot()).toMatchObject({ at: 'forward/attach-1', mirror: 'none', link: 'none', canRollback: false })
    await expect(decline('forward/attach-1', 'ONE COPY')).rejects.toMatchObject({ code: 'E_STATE' })
    expect(revision(second)).toBe(before)
    expect(isOpen(bench)).toBe(false)
  })

  test('is never written when it belongs to something else', async () => {
    const { bench, second } = await paired()
    const file = join(second.root, 'session.json')
    const own = readFileSync(file, 'utf8')
    const journal = JSON.parse(own) as Journal
    const manifest = join(second.root, 'backup/manifest.json')
    const list = readFileSync(manifest, 'utf8')
    bench.second = second
    const refused = async (): Promise<void> => {
      const engine = await bench.engine()
      const before = readFileSync(file, 'utf8')
      expect(engine.snapshot().mirror).toBe('lost')
      await expect(engine.pair()).rejects.toMatchObject({ code: 'E_COPY' })
      await engine.act({ type: 'link', link: 'serial' })
      await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_COPY' })
      await engine.act({ type: 'unlink' })
      expect(readFileSync(file, 'utf8')).toBe(before)
    }
    writeFileSync(file, JSON.stringify({ ...journal, nonce: 'f'.repeat(16) }))
    await refused()
    writeFileSync(file, JSON.stringify({ ...journal, revision: journal.revision + 1000 }))
    await refused()
    writeFileSync(file, own)
    writeFileSync(manifest, list.replace(/"sha256":"[0-9a-f]{64}"/, `"sha256":"${'0'.repeat(64)}"`))
    await refused()
  })

  test('keeps its own whole manifest while the first is being read again', async () => {
    const { bench, second } = await paired()
    const mine = join(bench.store.root, 'backup/manifest.json')
    const theirs = readFileSync(join(second.root, 'backup/manifest.json'), 'utf8')
    writeFileSync(mine, theirs.replace('"complete":true', '"complete":false'))
    expect(readFileSync(mine, 'utf8')).not.toBe(theirs)
    bench.second = second
    expect((await bench.engine()).snapshot().mirror).toBe('kept')
    expect(readFileSync(join(second.root, 'backup/manifest.json'), 'utf8')).toBe(theirs)
  })

  test('that cannot be written can be given up while it is still chosen', async () => {
    const bench = from('copy')
    const full: Store = { label: 'full', open: async () => null, remove: async () => {}, create: async () => { throw new Error('no space') } }
    const engine = await Engine.open(host(bench, { second: full }), bench.tuning())
    await expect(engine.act({ type: 'step', at: 'forward/copy', input: {} })).rejects.toThrow()
    expect(engine.snapshot().at).toBe('forward/copy')
    await engine.act({ type: 'step', at: 'forward/copy', input: { phrase: 'ONE COPY' } })
    expect(engine.snapshot()).toMatchObject({ mirror: 'none' })
    expect(engine.snapshot().at).not.toBe('forward/copy')
  })

  test('with another session in it is refused before the first copy', async () => {
    const { second } = await paired()
    const bench = make()
    await bench.drive(await bench.engine(), 'copy')
    bench.second = second
    const before = readFileSync(join(second.root, 'session.json'), 'utf8')
    await expect((await bench.engine()).act({ type: 'step', at: 'forward/copy', input: {} })).rejects.toMatchObject({ code: 'E_COPY' })
    expect(readFileSync(join(second.root, 'session.json'), 'utf8')).toBe(before)
  })

  test('that fails while the settings are saved stops the keys, not the saving', async () => {
    const { bench, second } = await paired()
    let broken = false
    const weak: Store = {
      label: 'weak',
      open: (path) => second.open(path),
      remove: (path) => second.remove(path),
      create: async (path) => {
        if (path === 'presave/opendot.tar') broken = true
        if (broken) throw new Error('no space')
        return second.create(path)
      },
    }
    const before = bench.userdata()
    const engine = await Engine.open(host(bench, { second: weak }), bench.tuning())
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_COPY' })
    expect(engine.snapshot()).toMatchObject({ at: 'forward/provision', mirror: 'lost' })
    expect(bench.userdata()).toEqual(before)
    await engine.act({ type: 'step', at: 'forward/provision', input: { phrase: 'ONE COPY' } })
    expect(engine.snapshot().at).toBe('forward/cold-a')
  })

  test('is not needed for the way back', async () => {
    const { bench, second } = await paired()
    bench.second = second
    await bench.drive(await bench.engine(), 'cold-a')
    bench.second = null
    const engine = await bench.engine()
    expect(engine.snapshot().mirror).toBe('lost')
    await bench.goBack(engine)
    isOld(bench)
  })
})

describe('the session file', () => {
  test('may be chosen after a restart of the flasher', async () => {
    const bench = from('attach-1')
    const { host: browser, again } = await downloading(bench)
    const engine = await Engine.open(browser, bench.tuning())
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_CONFIRM' })
    expect(isOpen(bench)).toBe(false)
    await again()
    bench.power()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_AGAIN' })
    expect(engine.snapshot()).toMatchObject({ at: 'forward/backup', canRollback: false })
    for (let turn = 0; turn < 12 && engine.snapshot().at !== 'forward/cold-a'; turn++) {
      await again()
      await engine.act({ type: 'step', at: engine.snapshot().at, input: { phrase: 'ONE COPY' } }).catch((error: { code: string }) => expect(error.code).toBe('E_CONFIRM'))
    }
    expect(engine.snapshot().at).toBe('forward/cold-a')
  })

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
  test('that began on another Echo takes nothing over from it', async () => {
    const bench = from('backup')
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    bench.dropAfter = bench.sent + 3000
    await expect(engine.act({ type: 'step', at: 'forward/backup', input: {} })).rejects.toMatchObject({ code: 'E_LINK' })
    const list = (): Manifest => JSON.parse(readFileSync(join(bench.store.root, 'backup/manifest.json'), 'utf8')) as Manifest
    const first = list().parts[0] as Manifest['parts'][number]
    const flash = join(bench.base, `root/dev/mtd${first.mtd}`)
    const data = readFileSync(flash)
    data.fill(0x5a, 100, 300)
    writeFileSync(flash, data)
    bench.power()
    await engine.act({ type: 'link', link: 'serial' })
    await engine.act({ type: 'step', at: 'forward/backup', input: {} })
    const { parts } = list()
    expect(new Set(parts.map((part) => part.boot)).size).toBe(1)
    expect(parts[0]?.boot).not.toBe(first.boot)
    expect(parts[0]?.sha256).not.toBe(first.sha256)
  })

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

describe('a disk without room', () => {
  test('stops the keys before the Echo is changed', async () => {
    const bench = from('attach-1')
    let full = true
    const { store } = bench
    const weak: Store = {
      label: 'weak',
      open: (path) => store.open(path),
      remove: (path) => store.remove(path),
      create: async (path) => {
        const writer = await store.create(path)
        return {
          write: async (data) => {
            if (full && path === 'session.json' && /"provision":\s*"started"/.test(Buffer.from(data).toString())) throw new Error('no space')
            await writer.write(data)
          },
          close: () => writer.close(),
        }
      },
    }
    const before = bench.userdata()
    const engine = await Engine.open(host(bench, { store: weak }), bench.tuning())
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toThrow('no space')
    await expect(engine.act({ type: 'step', at: 'forward/provision', input: {} })).rejects.toThrow('no space')
    expect(engine.snapshot().started).toBe(false)
    expect(bench.userdata()).toEqual(before)
    full = false
    await engine.act({ type: 'step', at: 'forward/provision', input: {} })
    expect(engine.snapshot().at).toBe('forward/cold-a')
  })
})

describe('flash with uncorrectable bits', () => {
  test('is noted in the backup', async () => {
    const bench = make()
    bench.faults({ ecc: [[0, 4096]] })
    await bench.drive(await bench.engine(), 'extract')
    const list = JSON.parse(readFileSync(join(bench.store.root, 'backup/manifest.json'), 'utf8')) as { parts: { ecc: number[] }[] }
    expect(list.parts[0]?.ecc).toEqual([4096])
  })
})

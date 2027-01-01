import { describe, expect, test, vi } from 'vitest'
import { sha } from '../../src/core/bytes'
import type { Permit } from '../../src/core/gate'
import { LinkLost } from '../../src/core/stop'
import {
  accepting, BOOT_IMAGE, chosen, flashed, IMAGE, LOADERS, named, opening, PAIR, PAIR_SENT, permitting, proving, ready, RECORD_IMAGES,
  RECORDS, refused, reopening, restarted, rig, setting, showing, silent, slot, taking, unit, whole, writingAll, type Rig,
} from '../../testkit/gate-rig'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))
vi.mock('../../shared/plan.json', async (original) => (await import('../../testkit/small-plan')).small(await original()))

const swapped = vi.hoisted(() => ({ on: false }))

vi.mock('../../src/core/identify', async (original) => {
  const real = await original<typeof import('../../src/core/identify')>()
  const savedVolume: typeof real.savedVolume = (given, name) => real.savedVolume(given, swapped.on ? 'boot_a' : name)
  return { ...real, savedVolume }
})

const THIRD = '33333333-3333-4333-8333-333333333333'
const B = 'b'.repeat(64)
const SYSTEM = IMAGE.sha256
const EMPTY = '0'.repeat(64)
const VOLUMES = ['boot_a', 'boot_b', 'system_a', 'system_b', 'cache', 'uboot_a', 'uboot_b']

const written = async (r: Rig) => {
  const shown = await ready(r)
  await r.session.echo.write(shown.permit, 'system_b', 'image')
  return shown
}

const again = async (r: Rig, accepted: Parameters<Rig['session']['echo']['attach']>[0]) => {
  await restarted(r, THIRD)
  await r.session.echo.attach(accepted)
}

const lately = (r: Rig, from: number): string[] => flashed(r.soft).slice(from)

describe('going on after a start of the Echo in the middle of writing', () => {
  test('gives a new permission once the Echo holds what was written and what was saved', async () => {
    const r = await rig()
    const { accepted, permit } = await written(r)
    await again(r, accepted)
    const from = flashed(r.soft).length
    const next = await r.session.proceed(accepted)
    const left = VOLUMES.filter((name) => name !== 'boot_b')
    expect(lately(r, from)).toEqual(left.map((name) => `verify ${name} 258048 ${name === 'system_b' ? IMAGE.full : whole.volumes[name]}`))
    await silent(r, () => r.session.echo.write(permit, 'boot_b', 'image'), 'E_LINK')
    await r.session.echo.write(next, 'boot_b', 'image')
    await r.session.echo.writePair(next, ...PAIR)
    await again(r, accepted)
    await r.session.proceed(accepted)
    expect(r.state.volumes).toMatchObject({
      system_b: IMAGE.full, boot_b: BOOT_IMAGE.full, uboot_a: LOADERS[0].full, uboot_b: LOADERS[1].full, system_a: whole.volumes.system_a,
    })
  })

  test('is refused before anything was written, after everything was, and with a proof of another step', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    await silent(r, () => r.session.proceed(accepted), 'E_STATE', /Nothing was being written/)
    await silent(r, () => r.session.proceed(permit as never), 'E_SESSION')
    await writingAll(r, permit)
    await r.session.finished(accepted)
    await silent(r, () => r.session.proceed(accepted), 'E_STATE', /Everything was written/)
  })

  test('is refused after a possible start from the flash, and for good', async () => {
    const r = await rig()
    const { accepted } = await written(r)
    r.restart(THIRD)
    await r.session.connect(r.od)
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
    await silent(r, () => r.session.proceed(accepted), 'E_SESSION')
  })

  test('is refused while the flash is not open on this connection', async () => {
    const r = await rig()
    const { accepted } = await written(r)
    await restarted(r, THIRD)
    await silent(r, () => r.session.proceed(accepted), 'E_STATE', /not opened on this connection/)
  })

  test.each(['system_b', 'system_a', 'uboot_a'])('is refused when %s holds something else now', async (name) => {
    const r = await rig()
    const { accepted } = await written(r)
    r.state.volumes[name] = B
    await again(r, accepted)
    await expect(r.session.proceed(accepted)).rejects.toMatchObject({ code: 'E_FLASHSTATE' })
  })

  test('is refused when the working copy of the backup was changed', async () => {
    const r = await rig()
    const { accepted } = await written(r)
    await again(r, accepted)
    const stored = r.shelf.bytes('backup.tar')
    stored[5000] = (stored[5000] as number) ^ 1
    await expect(r.session.proceed(accepted)).rejects.toMatchObject({ code: 'E_DISK' })
  })
})

describe('a write of the system empties the kernel of its slot', () => {
  test.each(['a', 'b'] as const)('so after a start behind system_%s only that kernel is written next', async (name) => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    const other = name === 'a' ? 'b' : 'a'
    await r.session.echo.write(permit, `system_${name}`, 'image')
    expect(r.state.volumes[`boot_${name}`]).toBe(EMPTY)
    await again(r, accepted)
    const next = await r.session.proceed(accepted)
    const others = [
      () => r.session.echo.write(next, `system_${other}`, 'image'), () => r.session.echo.write(next, `boot_${other}`, 'image'),
      () => r.session.echo.record(next, 'image', RECORDS[0]), () => r.session.echo.writePair(next, ...PAIR),
      () => r.session.echo.access(next), () => r.session.echo.provision(next, 'saved.tar'), () => r.session.echo.baseline(next, 'first.tar'),
    ]
    for (const work of others) await silent(r, work, 'E_STATE', new RegExp(`anything else: boot_${name}`))
    await r.session.echo.write(next, `boot_${name}`, 'image')
    await r.session.echo.write(next, `system_${other}`, 'image')
  })

  test('so nothing is finished when the kernel was written before its system', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    await writingAll(r, permit)
    await r.session.echo.write(permit, 'boot_a', 'image')
    r.state.volumes.system_a = B
    await r.session.echo.write(permit, 'system_a', 'image')
    expect(r.state.volumes.boot_a).toBe(EMPTY)
    await silent(r, () => r.session.finished(accepted), 'E_STATE', /anything else: boot_a/)
  })
})

describe('a write that the Echo did not confirm', () => {
  test.each(['a code', 'another sum', 'no line'])('with %s is only repeated', async (how) => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    const real = r.state.wrong
    r.state.wrong = (job, args) => {
      if (args[0] !== 'write') return job
      if (how === 'a code') return { ...job, code: 1 }
      return { ...job, lines: how === 'no line' ? [] : job.lines.map((line) => line.replace(SYSTEM, B)) }
    }
    await r.session.echo.write(permit, 'system_b', 'image')
    r.state.wrong = real
    r.state.volumes.system_b = B
    await silent(r, () => r.session.echo.write(permit, 'boot_b', 'image'), 'E_STATE', /anything else: system_b, boot_b/)
    await silent(r, () => r.session.echo.write(permit, 'system_a', 'image'), 'E_STATE', /anything else: system_b, boot_b/)
    await silent(r, () => r.session.finished(accepted), 'E_STATE', /anything else: system_b, boot_b/)
    await again(r, accepted)
    const next = await r.session.proceed(accepted)
    await silent(r, () => r.session.echo.write(next, 'boot_b', 'image'), 'E_STATE', /anything else: system_b, boot_b/)
    await r.session.echo.write(next, 'system_b', 'image')
    await r.session.echo.write(next, 'boot_b', 'image')
  })

  test.each(['through', 'not through'])('because the connection was lost goes on when the write was %s', async (how) => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    vi.spyOn(r.od, 'drain').mockImplementationOnce(async () => {
      throw new LinkLost()
    })
    await expect(r.session.echo.write(permit, 'system_b', 'image')).rejects.toMatchObject({ code: 'E_LINK' })
    if (how === 'not through') r.state.volumes.system_b = B
    await r.session.connect(r.od)
    await r.session.echo.attach(accepted)
    const next = await r.session.proceed(accepted)
    const kernel = () => r.session.echo.write(next, 'boot_b', 'image')
    if (how === 'not through') {
      await silent(r, kernel, 'E_STATE', /anything else: system_b, boot_b/)
      await r.session.echo.write(next, 'system_b', 'image')
    }
    await kernel()
    expect(r.state.volumes).toMatchObject({ system_b: IMAGE.full, boot_b: BOOT_IMAGE.full })
  })

  test('is not counted when nothing was sent', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    r.state.boot = THIRD
    await silent(r, () => r.session.echo.access(permit), 'E_LINK')
    await r.session.connect(r.od, true)
    await r.session.echo.attach(accepted)
    await r.session.echo.baseline(await r.session.proceed(accepted), 'first.tar')
  })

  test('is never a provision without the access files, which the Echo refuses', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    const provision = (given: Permit) => r.session.echo.provision(given, 'saved.tar')
    await silent(r, () => provision(permit), 'E_STATE', /access files are written before/)
    expect(r.record.text).toBe('attached')
    const real = r.state.wrong
    r.state.wrong = (job, args) => (args[0] === 'access' ? { ...job, lines: [] } : job)
    await r.session.echo.access(permit)
    r.state.wrong = real
    await again(r, accepted)
    const next = await r.session.proceed(accepted)
    await silent(r, () => provision(next), 'E_STATE', /anything else: access/)
    await setting(r, next)
  })

  test.each(['access', 'provision'] as const)('counts for the settings: %s', async (name) => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    const settings = {
      access: (given: typeof permit) => r.session.echo.access(given),
      provision: (given: typeof permit) => r.session.echo.provision(given, 'saved.tar'),
    }
    if (name === 'provision') await r.session.echo.access(permit)
    const real = r.state.wrong
    r.state.wrong = (job, args) => (args[0] === name ? { ...job, lines: [] } : job)
    await settings[name](permit)
    r.state.wrong = real
    await again(r, accepted)
    const next = await r.session.proceed(accepted)
    await silent(r, () => r.session.echo.write(next, 'system_b', 'image'), 'E_STATE', new RegExp(`anything else: ${name}`))
    await settings[name](next)
    await setting(r, next)
    await r.session.echo.write(next, 'system_b', 'image')
  })

  test('counts for both loaders of the pair', async () => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    r.state.wrong = (job, args) => (args[0] === 'write-pair' ? { ...job, lines: job.lines.slice(0, 1) } : job)
    await r.session.echo.writePair(permit, ...PAIR)
    r.state.volumes.uboot_b = B
    await again(r, accepted)
    const next = await r.session.proceed(accepted)
    await silent(r, () => r.session.echo.write(next, 'system_b', 'image'), 'E_STATE', /anything else: uboot_b/)
    r.state.wrong = (job) => job
    await r.session.echo.writePair(next, ...PAIR)
    await r.session.echo.write(next, 'system_b', 'image')
  })

  test('and that is confirmed the second time counts as written', async () => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    const real = r.state.wrong
    r.state.wrong = (job, args) => (args[0] === 'write' ? { ...job, lines: [] } : job)
    await r.session.echo.write(permit, 'system_b', 'image')
    r.state.wrong = real
    await r.session.echo.write(permit, 'system_b', 'image')
    await again(r, accepted)
    await r.session.proceed(accepted)
  })
})

describe('a write that the Echo refused before it changed anything', () => {
  const refusing = async (r: Rig, work: () => Promise<unknown>, after: () => void = () => {}): Promise<void> => {
    const volumes = { ...r.state.volumes }
    const real = r.state.wrong
    r.state.wrong = (job, args) => (args[0]?.startsWith('write') ? { ...job, code: 1, lines: [] } : job)
    await work()
    r.state.wrong = real
    Object.assign(r.state.volumes, volumes)
    after()
  }

  test('does not have to be repeated, and still counts as not written', async () => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    await refusing(r, () => r.session.echo.write(permit, 'system_b', 'image'))
    await silent(r, () => r.session.echo.write(permit, 'system_a', 'image'), 'E_STATE', /anything else: system_b, boot_b/)
    await again(r, accepted)
    await r.session.proceed(accepted)
    r.state.volumes.system_b = B
    await again(r, accepted)
    await refused(r.session.proceed(accepted), 'E_FLASHSTATE', /does not hold system_b/)
    r.state.volumes.system_b = whole.volumes.system_b as string
    const next = await r.session.proceed(accepted)
    await slot(r, next, 'a', RECORDS[1])
    await r.session.echo.writePair(next, ...PAIR)
    await silent(r, () => r.session.finished(accepted), 'E_STATE', /Not everything was written/)
    await slot(r, next, 'b', RECORDS[1])
    await r.session.finished(accepted)
  })

  test('leaves what was written before it as written, also when it is refused twice', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    await writingAll(r, permit)
    const repeats = [
      (given: Permit) => r.session.echo.write(given, 'system_b', 'image'), (given: Permit) => r.session.echo.write(given, 'boot_a', 'image'),
      (given: Permit) => r.session.echo.record(given, 'image', RECORDS[1]), (given: Permit) => r.session.echo.writePair(given, ...PAIR),
    ]
    let given = permit
    for (const work of repeats) {
      await refusing(r, () => work(given))
      await refusing(r, () => work(given))
      await silent(r, () => r.session.finished(accepted), 'E_STATE', /anything else/)
      await again(r, accepted)
      given = await r.session.proceed(accepted)
    }
    await r.session.finished(accepted)
  })

  test('does not let the record of the first system stand for the one of both', async () => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    await slot(r, permit, 'b', RECORDS[0])
    await r.session.echo.write(permit, 'system_a', 'image')
    await r.session.echo.write(permit, 'boot_a', 'image')
    await r.session.echo.writePair(permit, ...PAIR)
    await refusing(r, () => r.session.echo.record(permit, 'image', RECORDS[1]))
    await again(r, accepted)
    const next = await r.session.proceed(accepted)
    await silent(r, () => r.session.finished(accepted), 'E_STATE', /Not everything was written/)
    await r.session.echo.record(next, 'image', RECORDS[1])
    await r.session.finished(accepted)
  })

  test('has to be repeated when the kernel of the slot was emptied', async () => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    await refusing(r, () => r.session.echo.write(permit, 'system_b', 'image'), () => void (r.state.volumes.boot_b = EMPTY))
    for (let time = 0; time < 2; time++) {
      await again(r, accepted)
      const next = await r.session.proceed(accepted)
      await silent(r, () => r.session.echo.write(next, 'system_a', 'image'), 'E_STATE', /anything else: system_b, boot_b/)
      r.state.volumes.boot_b = whole.volumes.boot_b as string
    }
  })

  test.each([0, 1])('has to be repeated when loader %i of the pair was written, however often the Echo starts and the check is cut off', async (at) => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    const names = ['uboot_a', 'uboot_b'] as const
    await refusing(r, () => r.session.echo.writePair(permit, ...PAIR), () => void (r.state.volumes[names[at] as string] = (LOADERS[at] as (typeof LOADERS)[0]).full))
    for (let cut = 1; cut <= 5; cut++) {
      await again(r, accepted)
      const flash = r.od.flash.bind(r.od)
      let left = cut
      const cutting = vi.spyOn(r.od, 'flash').mockImplementation(async (...given) => {
        if (--left === 0) throw new LinkLost()
        return flash(...given)
      })
      await refused(r.session.proceed(accepted), 'E_LINK')
      cutting.mockRestore()
      await r.session.connect(r.od)
    }
    await again(r, accepted)
    const next = await r.session.proceed(accepted)
    await silent(r, () => r.session.echo.write(next, 'system_b', 'image'), 'E_STATE', new RegExp(`anything else: ${names[1 - at]}`))
    await r.session.echo.writePair(next, ...PAIR)
    await r.session.echo.write(next, 'system_b', 'image')
  })

  test('does not bring back the proof of a kernel when only its system was confirmed', async () => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    await r.session.echo.write(permit, 'system_b', 'image')
    r.state.volumes.boot_b = whole.volumes.boot_b as string
    await again(r, accepted)
    const next = await r.session.proceed(accepted)
    await silent(r, () => r.session.echo.write(next, 'system_a', 'image'), 'E_STATE', /anything else: boot_b/)
  })
})

describe('the files for the settings', () => {
  test('are the ones of the checked copy, whatever lies in the Echo', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    const names = ['access/authorized_keys', 'access/dropbear_ed25519_host_key', 'access/wlan-mac', 'access/wpa_supplicant.conf'] as const
    const strange = new Uint8Array(9).fill(7)
    for (const name of [...names, 'access/other', 'stage/api.key', 'stage/other']) r.state.files.set(`/run/od1/files/${name}`, strange)
    const seen: Record<string, string[]> = {}
    r.state.wrong = (job, args) => {
      const [command = '', folder = ''] = args
      seen[command] = [...r.state.files].filter(([name]) => name.startsWith(`${folder}/`)).map(([name, data]) => `${name.slice('/run/od1/files/'.length)} ${sha(data)}`).sort()
      return job
    }
    const other = Object.entries(unit).filter(([name]) => ![...names, 'stage/api.key'].includes(name)).map(([, data]) => sha(data))
    const before = new Set(r.state.files.keys())
    await setting(r, permit)
    expect(other).toHaveLength(Object.keys(unit).length - 5)
    expect([...r.state.files].filter(([name, data]) => !before.has(name) || other.includes(sha(data))).map(([name]) => name)).toEqual([])
    expect(seen.access).toEqual(names.map((name) => `${name} ${sha(unit[name])}`))
    expect(seen.provision).toEqual([`stage/api.key ${sha(unit['stage/api.key'])}`])
  })
})

describe('the commands for the rest of the installation', () => {
  test('are the ones of the reviewed program, and only those that change nothing need no permission', async () => {
    const r = await rig()
    const { accepted } = await reopening(r)
    const permit = await r.session.permit(accepted)
    const from = flashed(r.soft).length
    await r.session.echo.untouched(permit)
    expect(r.record.text).toBe('attached')
    await setting(r, permit)
    await r.session.echo.baseline(permit, 'first.tar')
    await r.session.echo.writePair(permit, ...PAIR)
    expect((await r.session.echo.verifyPair(...PAIR)).code).toBe(0)
    await r.session.echo.detach()
    expect(lately(r, from)).toEqual([
      'access check', 'access /run/od1/files/access', 'provision /run/od1/files/stage saved.tar', 'baseline first.tar', `write-pair ${PAIR_SENT}`, `verify-pair ${PAIR_SENT}`, 'detach',
    ])
    expect(r.record.text).toBe('writing')
  })

  test.each(['access', 'untouched', 'baseline'] as const)('%s needs the permission', async (name) => {
    const r = await rig()
    const { accepted } = await reopening(r)
    for (const given of [accepted, {}, undefined]) await silent(r, async () => r.session.echo[name](given as never, 'file' as never), 'E_SESSION')
    expect(r.record.text).toBe('attached')
  })

  test('nothing is sent after the flash was closed, until it is opened again', async () => {
    const r = await rig()
    const { permit } = await written(r)
    await r.session.echo.detach()
    await silent(r, () => r.session.echo.write(permit, 'boot_b', 'image'), 'E_STATE', /not opened on this connection/)
    await silent(r, () => r.session.echo.verifyPair(...PAIR), 'E_STATE')
    await silent(r, () => r.session.echo.detach(), 'E_STATE')
  })

  test('a volume that is never written is refused before it is sent', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    for (const name of ['idme_nand', 'tee1', 'userdata', 'uboot', 'uboot_a', 'cache', 'constructor']) {
      await silent(r, () => r.session.echo.write(permit, name as never, 'image'), 'E_ARGS')
    }
    expect(r.record.text).toBe('attached')
  })
})

describe('what the engine is told', () => {
  test('is a frozen copy that belongs to the present file', async () => {
    const r = await rig()
    const { accepted } = await permitting(r)
    const facts = r.session.facts(accepted)
    expect(facts).toEqual({
      fingerprint: whole.fingerprint, sha256: sha(r.shelf.bytes('backup.tar')), release: expect.any(String), volumes: whole.volumes,
    })
    expect([Object.isFrozen(facts), Object.isFrozen(facts.volumes)]).toEqual([true, true])
    r.session.flashStarted()
    expect(() => r.session.facts(accepted)).toThrow(/not valid any more/)
  })

  test('the loaders of the way back come out of the backup', async () => {
    const r = await rig()
    const { recognised, file } = await showing(r)
    const accepted = await r.session.accept(recognised, await chosen(file))
    const loaders = await r.session.loaders(accepted)
    expect(sha(loaders.uboot_a)).toBe(whole.volumes.uboot_a)
    expect(sha(loaders.uboot_b)).toBe(whole.volumes.uboot_b)
    expect(named(r.soft)).toEqual([])
  })

  test('the loaders are not given when they are not the ones that the backup was recognised with', async () => {
    const r = await rig()
    const { recognised, file } = await showing(r)
    const accepted = await r.session.accept(recognised, await chosen(file))
    swapped.on = true
    await expect(r.session.loaders(accepted)).rejects.toMatchObject({ code: 'E_DISK', message: expect.stringMatching(/gone or changed/) })
    swapped.on = false
  })

  test('the loaders are not given out of a damaged copy', async () => {
    const r = await rig()
    const { recognised, file } = await showing(r)
    const accepted = await r.session.accept(recognised, await chosen(file))
    r.shelf.bytes('backup.tar').fill(0x33, 100000)
    await expect(r.session.loaders(accepted)).rejects.toMatchObject({ code: expect.stringMatching(/^E_(BACKUP|DISK)$/) })
  })
})

describe('a reading', () => {
  test('is refused while the flash is open, also in a new session, so no backup is made of a memory that moves', async () => {
    const r = await rig()
    await opening(r)
    const read = r.soft.count('nand')
    await silent(r, () => taking(r), 'E_STATE', /open already/)
    await r.session.close()
    const next = await rig({ journal: r.record.text })
    next.state.attached = true
    await silent(next, () => taking(next), 'E_STATE', /open already/)
    expect([r.soft.count('nand'), next.soft.count('nand')]).toEqual([read, 0])
    next.restart(THIRD)
    await next.session.connect(next.od)
    await next.session.check(await taking(next))
  })

  test('is refused while an earlier check is open or the Echo works, before a piece is read', async () => {
    const r = await rig()
    r.state.rolling = 'system_b factory'
    await silent(r, () => taking(r), 'E_STATE', /earlier check is still open/)
    r.state.rolling = null
    r.state.job = 'running'
    r.state.stuck = true
    await silent(r, () => taking(r), 'E_BUSY')
    expect(r.soft.count('nand')).toBe(0)
  })
})

describe('a new start of the Echo that nobody vouches for', () => {
  test.each([['a shown file', accepting], ['an accepted way back', proving]] as const)('voids %s before anything is opened', async (_, until) => {
    const r = await rig()
    const { accepted } = await until(r)
    r.state.volumes.system_a = B
    r.restart(THIRD)
    await r.session.connect(r.od)
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
    await silent(r, () => r.session.permit(accepted), 'E_SESSION')
    expect(() => r.session.facts(accepted)).toThrow(/not valid any more/)
  })

  test('is remembered over a connection in between, and the same start voids nothing', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    r.session.disconnected()
    await r.session.connect(r.od)
    await r.session.echo.attach(accepted)
    r.restart(THIRD)
    await r.session.connect(r.od)
    await r.session.connect(r.od, true)
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
  })
})

describe('a command that ended while the connection was away', () => {
  test('is collected, and the flash is opened', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    r.session.disconnected()
    r.state.job = 'done'
    await r.session.connect(r.od)
    await r.session.echo.attach(accepted)
    expect(r.state.job).toBe('none')
  })
})

describe('an image', () => {
  test.each([
    ['system_a', SYSTEM], ['system_b', SYSTEM], ['boot_a', BOOT_IMAGE.sha256], ['boot_b', BOOT_IMAGE.sha256],
  ] as const)('for %s goes out with the sum of the checked release', async (name, sum) => {
    const r = await rig()
    const { permit } = await ready(r)
    await r.session.echo.write(permit, name, 'image')
    expect(flashed(r.soft).at(-1)).toBe(`write ${name} image ${sum}`)
  })

  test('is not sent when the working copy holds another one', async () => {
    const r = await rig()
    const { permit } = await ready(r)
    const file = await r.store.last().file()
    const spoilt = new Uint8Array(await file.arrayBuffer()).map((byte) => byte ^ 1)
    r.store.on.file = async () => new Blob([spoilt])
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image'), 'E_DISK', /working copy/)
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image'), 'E_SESSION')
  })

  test('of the record is sent with the sum of its bytes, and the Echo has to hold all of it', async () => {
    const r = await rig()
    const { accepted, permit } = await ready(r)
    await r.session.echo.record(permit, 'image', RECORDS[0])
    expect(flashed(r.soft).at(-1)).toBe(`write cache image ${RECORD_IMAGES[0].sha256}`)
    await again(r, accepted)
    const from = flashed(r.soft).length
    await r.session.proceed(accepted)
    expect(lately(r, from)).toContain(`verify cache 258048 ${RECORD_IMAGES[0].full}`)
  })
})

describe('the settings of an earlier installation', () => {
  const found = (r: Rig): void => {
    r.state.wrong = (job, args) => (args[0] === 'access' ? { code: 1, lines: ['opendot-flash: REFUSED: userdata already holds techo5-linux'] } : job)
  }

  const writes: [string, (r: Rig, permit: Permit) => Promise<unknown>][] = [
    ['the access files', (r, permit) => r.session.echo.access(permit)],
    ['the settings', (r, permit) => r.session.echo.provision(permit, 'saved.tar')],
    ['the first backup', (r, permit) => r.session.echo.baseline(permit, 'first.tar')],
    ['a volume', (r, permit) => r.session.echo.write(permit, 'system_b', 'image')],
    ['the record', (r, permit) => r.session.echo.record(permit, 'image', RECORDS[0])],
    ['the loaders', (r, permit) => r.session.echo.writePair(permit, ...PAIR)],
  ]

  test.each(writes)('are looked for before %s', async (_, work) => {
    const r = await rig()
    const { accepted } = await reopening(r)
    const permit = await r.session.permit(accepted)
    await silent(r, () => work(r, permit), 'E_STATE', /not checked yet/)
    expect(r.record.text).toBe('attached')
    await r.session.echo.untouched(permit)
    await setting(r, permit)
    await work(r, permit)
  })

  test.each(writes)('take the permission away, so nothing is written: %s', async (_, work) => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    found(r)
    await refused(r.session.echo.untouched(permit), 'E_FLASHSTATE', /earlier installation/)
    r.state.wrong = (job) => job
    await silent(r, () => work(r, permit), 'E_SESSION')
    const next = await r.session.permit(accepted)
    await silent(r, () => work(r, next), 'E_STATE', /not checked yet/)
    expect(r.record.text).toBe('attached')
  })

  test.each(['has an upd_marker or is corrupted', 'cannot be read in full', 'does not mount read-only, it may never have been formatted'])(
    'are not named when userdata %s', async (reason) => {
      const r = await rig()
      const { permit } = await permitting(r)
      r.state.wrong = (job, args) => (args[0] === 'access' ? { code: 1, lines: [`opendot-flash: REFUSED: userdata ${reason}`] } : job)
      await refused(r.session.echo.untouched(permit), 'E_FLASH', /could not be checked/)
      expect(r.record.text).toBe('attached')
    })

  test('are looked for again with every new permission', async () => {
    const r = await rig()
    const { accepted } = await permitting(r)
    const permit = await r.session.permit(accepted)
    await silent(r, () => r.session.echo.access(permit), 'E_STATE', /not checked yet/)
  })

  test('are not looked for any more once writing began', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    await r.session.echo.access(permit)
    await silent(r, () => r.session.echo.untouched(permit), 'E_STATE', /had begun/)
  })

  test('need the line of the Echo, not only its code', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    r.state.wrong = (job, args) => (args[0] === 'access' ? { ...job, lines: [] } : job)
    await refused(r.session.echo.untouched(permit), 'E_FLASH')
  })

  test('are looked for with a command that only reads, and no file is sent for it', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    const from = flashed(r.soft).length
    const files = [...r.state.files.keys()]
    await r.session.echo.untouched(permit)
    expect(lately(r, from)).toEqual(['access check'])
    expect([...r.state.files.keys()]).toEqual(files)
  })

  test('are not looked for when the working copy is gone', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    r.shelf.files.delete('backup.tar')
    await silent(r, () => r.session.echo.untouched(permit), 'E_DISK', /working copy/)
  })

  test('are needed to go on, also when the note of writing was kept and nothing was sent', async () => {
    const r = await rig()
    const { accepted, recognised, file } = await written(r)
    const other = await r.session.accept(recognised, await chosen(file))
    await again(r, other)
    await silent(r, () => r.session.proceed(other), 'E_STATE', /not checked yet/)
    await r.session.echo.attach(accepted)
    await r.session.proceed(accepted)
  })
})

describe('an old permission', () => {
  test('is gone after the flash was closed, also when it is opened again on the same connection', async () => {
    const r = await rig()
    const { accepted, permit } = await written(r)
    await r.session.echo.detach()
    await r.session.echo.attach(accepted)
    await silent(r, () => r.session.echo.write(permit, 'boot_b', 'image'), 'E_SESSION')
    await r.session.echo.write(await r.session.proceed(accepted), 'boot_b', 'image')
  })

  test('is gone after going on failed on the same connection', async () => {
    const r = await rig()
    const { accepted, permit } = await written(r)
    r.state.volumes.uboot_a = B
    await refused(r.session.proceed(accepted), 'E_FLASHSTATE')
    await silent(r, () => r.session.echo.write(permit, 'boot_b', 'image'), 'E_SESSION')
  })
})

describe('going on', () => {
  test('is refused while a rollback is open on the Echo', async () => {
    const r = await rig()
    const { accepted } = await written(r)
    r.state.rolling = 'system_b factory'
    await silent(r, () => r.session.proceed(accepted), 'E_STATE', /earlier check is still open/)
  })
})

describe('the end', () => {
  test('is not noted while a repeated write is open', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    await writingAll(r, permit)
    r.state.wrong = (job, args) => (args[0] === 'write' ? { ...job, code: 1 } : job)
    await r.session.echo.write(permit, 'boot_b', 'image')
    await silent(r, () => r.session.finished(accepted), 'E_STATE', /anything else: boot_b/)
    expect(r.record.text).toBe('writing')
  })

  test('is not noted after a possible start from the flash', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    await writingAll(r, permit)
    r.session.flashStarted()
    await silent(r, () => r.session.finished(accepted), 'E_SESSION')
    expect(r.record.text).toBe('writing')
  })

  test.each(['access', 'provision'] as const)('is not noted without %s', async (name) => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    if (name === 'provision') await r.session.echo.access(permit)
    const volumes = [
      ...(['system_b', 'boot_b', 'system_a', 'boot_a'] as const).map((volume) => () => r.session.echo.write(permit, volume, 'image')),
      () => r.session.echo.record(permit, 'image', RECORDS[0]), () => r.session.echo.writePair(permit, ...PAIR),
    ]
    for (const work of volumes) await silent(r, work, 'E_STATE', /settings are written before/)
    await r.session.echo.baseline(permit, 'first.tar')
    await silent(r, () => r.session.finished(accepted), 'E_STATE', /Not everything was written/)
  })
})

describe('a doubt about a new start', () => {
  test('is kept when the connection that brought it failed', async () => {
    const r = await rig()
    const { accepted } = await proving(r)
    r.restart(THIRD)
    vi.spyOn(r.od, 'hello').mockRejectedValueOnce(new LinkLost())
    await refused(r.session.connect(r.od), 'E_LINK')
    await r.session.connect(r.od, true)
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
  })

  test('ends when the same start answers', async () => {
    const r = await rig()
    const { accepted } = await proving(r)
    vi.spyOn(r.od, 'hello').mockRejectedValueOnce(new LinkLost())
    await refused(r.session.connect(r.od), 'E_LINK')
    await r.session.connect(r.od)
    await restarted(r, THIRD)
    await r.session.echo.attach(accepted)
  })
})

describe('a refused reading', () => {
  test.each(['the flash is open', 'an earlier check is open'])('leaves an accepted way back as it was when %s', async (why) => {
    const r = await rig()
    const { accepted } = await reopening(r)
    if (why !== 'the flash is open') Object.assign(r.state, { attached: false, rolling: 'system_b factory' })
    await silent(r, () => taking(r), 'E_STATE')
    Object.assign(r.state, { attached: true, rolling: null })
    await r.session.permit(accepted)
  })
})

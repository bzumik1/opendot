import { describe, expect, test, vi } from 'vitest'
import { sha } from '../../src/core/bytes'
import {
  accepting, BOOT_IMAGE, chosen, flashed, IMAGE, named, opening, PAIR, permitting, proving, RECORD_IMAGE, refused, reopening, restarted, rig,
  showing, silent, taking, whole, writingAll, type Rig,
} from '../../testkit/gate-rig'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))
vi.mock('../../shared/plan.json', async (original) => (await import('../../testkit/small-plan')).small(await original()))

const THIRD = '33333333-3333-4333-8333-333333333333'
const B = 'b'.repeat(64)
const [A_FILE, B_FILE] = PAIR
const SYSTEM = IMAGE.sha256
const VOLUMES = ['boot_a', 'boot_b', 'system_a', 'system_b', 'cache', 'uboot_a', 'uboot_b']

const written = async (r: Rig) => {
  const shown = await permitting(r)
  await r.session.echo.write(shown.permit, 'system_b', 'image', IMAGE)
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
    expect(lately(r, from)).toEqual(VOLUMES.map((name) => `verify ${name} 258048 ${name === 'system_b' ? SYSTEM : whole.volumes[name]}`))
    await silent(r, () => r.session.echo.write(permit, 'boot_b', 'image', BOOT_IMAGE), 'E_LINK')
    await r.session.echo.write(next, 'boot_b', 'image', BOOT_IMAGE)
    await r.session.echo.writePair(next, A_FILE, B_FILE)
    await again(r, accepted)
    await r.session.proceed(accepted)
    expect(r.state.volumes).toMatchObject({ system_b: SYSTEM, boot_b: BOOT_IMAGE.sha256, uboot_a: A_FILE.sum, uboot_b: B_FILE.sum, system_a: whole.volumes.system_a })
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

describe('a write that the Echo did not confirm', () => {
  test.each(['a code', 'another sum', 'no line'])('with %s leaves no way on', async (how) => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    const real = r.state.wrong
    r.state.wrong = (job, args) => {
      if (args[0] !== 'write') return job
      if (how === 'a code') return { ...job, code: 1 }
      return { ...job, lines: how === 'no line' ? [] : job.lines.map((line) => line.replace(SYSTEM, B)) }
    }
    await r.session.echo.write(permit, 'system_b', 'image', IMAGE)
    r.state.wrong = real
    await again(r, accepted)
    await silent(r, () => r.session.proceed(accepted), 'E_STATE', /system_b was not confirmed/)
  })

  test('because the connection was lost leaves no way on', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    r.soft.before = (command) => {
      if (command.name === 'poll') r.soft.unplug()
    }
    await expect(r.session.echo.write(permit, 'system_b', 'image', IMAGE)).rejects.toMatchObject({ code: 'E_LINK' })
    await silent(r, () => r.session.proceed(accepted), 'E_LINK')
  })

  test('counts for both loaders of the pair', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    r.state.wrong = (job, args) => (args[0] === 'write-pair' ? { ...job, lines: job.lines.slice(0, 1) } : job)
    await r.session.echo.writePair(permit, A_FILE, B_FILE)
    await again(r, accepted)
    await silent(r, () => r.session.proceed(accepted), 'E_STATE', /uboot_b was not confirmed/)
  })

  test('and that is confirmed the second time counts as written', async () => {
    const r = await rig()
    const { accepted, permit } = await permitting(r)
    const real = r.state.wrong
    r.state.wrong = (job, args) => (args[0] === 'write' ? { ...job, lines: [] } : job)
    await r.session.echo.write(permit, 'system_b', 'image', IMAGE)
    r.state.wrong = real
    await r.session.echo.write(permit, 'system_b', 'image', IMAGE)
    await again(r, accepted)
    await r.session.proceed(accepted)
  })
})

describe('the commands for the rest of the installation', () => {
  test('are the ones of the reviewed program, and only those that change nothing need no permission', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    const from = flashed(r.soft).length
    await r.session.echo.untouched(permit, 'access')
    expect(r.record.text).toBe('attached')
    await r.session.echo.access(permit, 'access')
    await r.session.echo.baseline(permit, 'first.tar')
    await r.session.echo.writePair(permit, A_FILE, B_FILE)
    expect((await r.session.echo.verifyPair(A_FILE, B_FILE)).code).toBe(0)
    await r.session.echo.detach()
    expect(lately(r, from)).toEqual([
      'access undo access', 'access access', 'baseline first.tar', `write-pair image-a ${A_FILE.sum} image-b ${B_FILE.sum}`,
      `verify-pair image-a ${A_FILE.sum} image-b ${B_FILE.sum}`, 'detach',
    ])
    expect(r.record.text).toBe('writing')
  })

  test.each(['access', 'untouched', 'baseline'] as const)('%s needs the permission', async (name) => {
    const r = await rig()
    const { accepted } = await reopening(r)
    for (const given of [accepted, {}, undefined]) await silent(r, () => r.session.echo[name](given as never, 'file'), 'E_SESSION')
    expect(r.record.text).toBe('attached')
  })

  test('nothing is sent after the flash was closed, until it is opened again', async () => {
    const r = await rig()
    const { permit } = await written(r)
    await r.session.echo.detach()
    await silent(r, () => r.session.echo.write(permit, 'boot_b', 'image', BOOT_IMAGE), 'E_STATE', /not opened on this connection/)
    await silent(r, () => r.session.echo.verifyPair(A_FILE, B_FILE), 'E_STATE')
    await silent(r, () => r.session.echo.detach(), 'E_STATE')
  })

  test('a volume that is never written is refused before it is sent', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    for (const name of ['idme_nand', 'tee1', 'userdata', 'uboot', 'uboot_a', 'constructor']) await silent(r, () => r.session.echo.write(permit, name, 'image', IMAGE), 'E_ARGS')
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
  test.each(['system_a', 'system_b', 'boot_a', 'boot_b'])('for %s is sent only when it is the one of the checked release', async (name) => {
    const r = await rig()
    const { permit } = await permitting(r)
    const right = name.startsWith('system') ? IMAGE : BOOT_IMAGE
    const wrong = name.startsWith('system') ? BOOT_IMAGE : IMAGE
    for (const image of [wrong, RECORD_IMAGE]) await silent(r, () => r.session.echo.write(permit, name, 'image', image), 'E_RELEASE')
    expect(r.record.text).toBe('attached')
    await r.session.echo.write(permit, name, 'image', right)
  })

  test('of the loaders is sent only as the pair of the checked release', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    for (const [a, b] of [[B_FILE, A_FILE], [A_FILE, A_FILE], [{ ...A_FILE, sum: B }, B_FILE]] as const) {
      await silent(r, () => r.session.echo.writePair(permit, a, b), 'E_RELEASE')
    }
    expect(r.record.text).toBe('attached')
    await r.session.echo.writePair(permit, ...PAIR)
  })
})

describe('the settings of an earlier installation', () => {
  test('stop the installation before the first write, and the note stays as it was', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    r.state.wrong = (job, args) => (args[0] === 'access' ? { code: 1, lines: ['opendot-flash: REFUSED: userdata holds other access files'] } : job)
    await refused(r.session.echo.untouched(permit, 'access'), 'E_FLASHSTATE', /earlier installation/)
    expect(r.record.text).toBe('attached')
    r.state.wrong = (job) => job
    await r.session.echo.untouched(permit, 'access')
    await r.session.echo.access(permit, 'access')
    await silent(r, () => r.session.echo.untouched(permit, 'access'), 'E_STATE', /had begun/)
  })
})

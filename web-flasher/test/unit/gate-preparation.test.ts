import { describe, expect, test, vi } from 'vitest'
import { crcRaw, sha, utf8, type Bytes } from '../../src/core/bytes'
import type { Accepted } from '../../src/core/gate'
import { LinkLost, Stop } from '../../src/core/stop'
import { Od1 } from '../../src/core/od1'
import { openSerial } from '../../src/host/serial'
import {
  accepting, asks, chosen, deferred, flashed, heldAnswer, heldEcho, heldRecord, heldVault, named, opening,
  outcomeOf, permitting, proving, ready, refused, reopening, restarted, rig, sending, silent, soon, SUM, takingAgain, tick,
  whole, writingAll, type Rig,
} from '../../testkit/gate-rig'
import { knownEcho, knownSoft, SAYS, type Job } from '../../testkit/known-echo'
import { BOOT, OTHER_BOOT, type SoftEcho } from '../../testkit/vault'
import { unitFiles } from '../../testkit/archive'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))
vi.mock('../../shared/plan.json', async (original) => (await import('../../testkit/small-plan')).small(await original()))

const THIRD_BOOT = '22222222-2222-4222-8222-222222222222'
const PEB = 262144
const VOLUMES = ['boot_a', 'boot_b', 'system_a', 'system_b', 'cache', 'uboot_a', 'uboot_b']
const VERIFIED = VOLUMES.map((name) => `verify ${name}`)
const ORDER = 'factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, uboot_b, uboot_a, userdata'
const SWAPPED = 'factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, uboot_a, uboot_b, userdata'
const MTD = 'MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard'
const other = knownEcho({ address: '020000000002' })

type Change = (answer: Job) => Job

const wrongly = (r: Rig, name: string, change: Change, word?: string): void => {
  r.state.wrong = (answer, args) => (args[0] === name && (word === undefined || args[1] === word) ? change(answer) : answer)
}

const without = (part: string): Change => (answer) => ({ ...answer, lines: answer.lines.filter((line) => !line.includes(part)) })
const changed = (from: string, to: string): Change => (answer) => ({ ...answer, lines: answer.lines.map((line) => line.replace(from, to)) })
const saying = (...lines: string[]): Change => (answer) => ({ ...answer, lines: [...answer.lines, ...lines.map((line) => `${SAYS}${line}`)] })
const ordering = (...lines: string[]): Change => (answer) => ({
  ...answer,
  lines: [...without('factory rollback order')(answer).lines, ...lines.map((line) => `${SAYS}${line}`)],
})
const code = (value: number | null): Change => (answer) => ({ ...answer, code: value })

const tried = (r: Rig): number => r.soft.asked.length

const nothingAsked = async (r: Rig, work: () => Promise<unknown>, stop: string, message?: RegExp): Promise<void> => {
  const before = tried(r)
  await refused(work(), stop, message)
  expect(tried(r)).toBe(before)
}

describe('the attach', () => {
  test('reads the identity block without opening the flash, and only then opens it', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const before = tried(r)
    await r.session.echo.attach(accepted)
    const names = r.soft.asked.slice(before).map(({ name }) => name)
    expect(names.filter((name) => name !== 'get')).toEqual(['hello', 'nand', 'rm', 'hello', 'flash', 'poll', 'log', 'reap'])
    expect(flashed(r.soft)).toEqual([`attach ${r.echo.fingerprint}`])
  })

  test('does not read the identity block when the flash is open already, and the Echo compares itself', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    const before = r.soft.count('nand')
    await r.session.echo.attach(accepted)
    expect(r.soft.count('nand')).toBe(before)
    r.state.unit = other.fingerprint
    await sending(r, () => r.session.echo.attach(accepted), ['attach'], 'E_DEVICE', /Connect the Echo of this backup, or read this one again/)
    await silent(r, () => r.session.echo.status(), 'E_STATE', /not opened on this connection/)
  })

  test('of another Echo than the backup is of is never made, and voids nothing', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const theirs = knownSoft(other)
    await r.session.connect(theirs.soft.od)
    await refused(r.session.echo.attach(accepted), 'E_DEVICE', /Connect the Echo of this backup, or read this one again/)
    expect(flashed(theirs.soft)).toEqual([])
    expect(theirs.state.attached).toBe(false)
    await r.session.connect(r.soft.od)
    await r.session.echo.attach(accepted)
  })

  const erased = (block: Uint8Array): void => void block.fill(0xff)

  const spoilt = (at: number) => (block: Uint8Array): void => void (block[at] = (block[at] as number) ^ 1)

  const moving = (soft: SoftEcho, change: (block: Uint8Array) => void = () => {}, old = erased, by = -1) => {
    const { peb, page, oob } = whole.rules.limits
    const raw = (peb / page) * (page + oob)
    let moved: { from: number; to: number; block: Bytes } | null = null
    soft.reading = (command, data, ecc) => {
      const [, mtd, offset, length] = command.words.map(Number) as [number, number, number, number]
      if (mtd !== whole.rules.device.ubiMtd) return { data, ecc }
      if (!moved) {
        moved = { from: offset, to: offset + by * peb, block: data.slice() }
        change(moved.block)
      }
      const read = data.slice()
      for (let at = 0; at < length / peb; at++) {
        if (offset + at * peb === moved.from) old(read.subarray(at * raw, (at + 1) * raw))
        if (offset + at * peb === moved.to) read.set(moved.block, at * raw)
      }
      return { data: read, ecc }
    }
  }

  test('goes on when UBI moved the identity block, after it was found by reading alone', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    moving(r.soft)
    const before = tried(r)
    await r.session.echo.attach(accepted)
    const names = r.soft.asked.slice(before).map(({ name }) => name)
    expect(names.filter((name) => name === 'nand').length).toBeGreaterThan(1)
    expect(names.lastIndexOf('nand')).toBeLessThan(names.indexOf('flash'))
    expect(flashed(r.soft)).toEqual([`attach ${r.echo.fingerprint}`])
  })

  test.each([-1, 2])('searches once, says how far it is, and finds the block moved by %i at once the next time', async (by) => {
    const r = await rig()
    const { accepted } = await accepting(r)
    moving(r.soft, undefined, undefined, by)
    const seen: [number, number][] = []
    await r.session.echo.attach(accepted, undefined, (done, total) => void seen.push([done, total]))
    const { size } = whole.manifest.mtds.find(({ index }) => index === whole.rules.device.ubiMtd) as { size: number }
    expect(seen.length).toBeGreaterThan(0)
    expect(seen).toEqual(seen.map((_, i) => [i * whole.rules.limits.nandChunk, size]))
    r.state.attached = false
    const before = r.soft.count('nand')
    await r.session.echo.attach(accepted, undefined, () => void seen.push([-1, -1]))
    expect(r.soft.count('nand')).toBe(before + 1)
    expect(seen).not.toContainEqual([-1, -1])
  })

  test('goes on when the old identity block holds other data and a whole one is elsewhere', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    moving(r.soft, undefined, spoilt(2 * (whole.rules.limits.page + whole.rules.limits.oob) + 20))
    await r.session.echo.attach(accepted)
    expect(flashed(r.soft)).toEqual([`attach ${r.echo.fingerprint}`])
  })

  test('is refused at once for a flash of another image, without a search', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    r.soft.reading = (_, data, ecc) => {
      const read = data.slice()
      for (let at = 0; at < read.length; at += (PEB / whole.rules.limits.page) * (whole.rules.limits.page + whole.rules.limits.oob)) reimaged(read.subarray(at))
      return { data: read, ecc }
    }
    const before = r.soft.count('nand')
    await silent(r, () => r.session.echo.attach(accepted), 'E_DEVICE', /Connect the Echo of this backup/)
    expect(r.soft.count('nand')).toBe(before + 1)
  })

  const reimaged = (block: Uint8Array): void => {
    const header = new DataView(block.buffer, block.byteOffset, 64)
    header.setUint32(24, header.getUint32(24) + 1)
    header.setUint32(60, crcRaw(block.subarray(0, 60)))
  }

  const lostIdentity: [string, (block: Uint8Array) => void][] = [
    ['is nowhere in the flash', erased],
    ['has other data at its new place', spoilt(2 * (whole.rules.limits.page + whole.rules.limits.oob) + 20)],
    ['has a damaged first header at its new place', spoilt(20)],
    ['belongs to another image of the flash at its new place', reimaged],
  ]

  test.each(lostIdentity)('is not made when the identity block %s', async (_, change) => {
    const r = await rig()
    const { accepted } = await accepting(r)
    moving(r.soft, change)
    await silent(r, () => r.session.echo.attach(accepted), 'E_DEVICE', /Connect the Echo of this backup, or read this one again/)
    expect(r.record.writes).toEqual([])
    r.soft.reading = (_, data, ecc) => ({ data, ecc })
    await r.session.echo.attach(accepted)
  })

  test('of another Echo is never made either when its identity block was moved', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const theirs = knownSoft(other)
    moving(theirs.soft)
    await r.session.connect(theirs.soft.od)
    await refused(r.session.echo.attach(accepted), 'E_DEVICE', /Connect the Echo of this backup, or read this one again/)
    expect(flashed(theirs.soft)).toEqual([])
    expect(theirs.state.attached).toBe(false)
  })

  test.each(VOLUMES)('after a moved identity block still leads to no permission when %s changed', async (name) => {
    const r = await rig()
    const { accepted } = await proving(r)
    await restarted(r)
    moving(r.soft)
    r.state.volumes[name] = SUM
    await r.session.echo.attach(accepted)
    await refused(r.session.permit(accepted), 'E_FLASHSTATE')
    expect(flashed(r.soft).filter((line) => /^(write|write-pair|access|provision) /.test(line))).toEqual([])
  })

  test('is not made when the Echo is cut off in the search for a moved identity block', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    moving(r.soft)
    const { reading } = r.soft
    r.soft.reading = (command, data, ecc) => {
      if (command.words[3] !== String(PEB)) r.soft.unplug()
      return reading(command, data, ecc)
    }
    await silent(r, () => r.session.echo.attach(accepted), 'E_LINK')
    expect(r.record.writes).toEqual([])
  })

  const busy: [string, (r: Rig) => void, string, RegExp][] = [
    ['the Echo still works', (r) => void Object.assign(r.state, { job: 'running', stuck: true }), 'E_BUSY', /still works/],
    ['a rollback is open', (r) => void (r.state.rolling = 'system_b factory'), 'E_STATE', /earlier check is still open/],
  ]

  test.each(busy)('is not made when %s', async (_, change, stop, message) => {
    const r = await rig()
    const { accepted } = await accepting(r)
    change(r)
    const read = r.soft.count('nand')
    await silent(r, () => r.session.echo.attach(accepted), stop, message)
    expect(r.soft.count('nand')).toBe(read)
    expect(r.record.writes).toEqual([])
  })

  test('is not made when the Echo is in another start than the connected one, and that connection is over', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    r.restart(OTHER_BOOT)
    const read = r.soft.count('nand')
    await silent(r, () => r.session.echo.attach(accepted), 'E_LINK')
    expect(r.soft.count('nand')).toBe(read)
    expect(r.record.writes).toEqual([])
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_LINK')
    await r.session.connect(r.soft.od, true)
    await r.session.echo.attach(accepted)
  })

  const answers: [string, string, Change][] = [
    ['ends with an error', 'E_FLASH', code(1)],
    ['ends with no code', 'E_FLASH', code(null)],
    ['does not name the flash', 'E_FLASH', without('MTD flags')],
    ['names other flags', 'E_FLASH', changed(MTD, MTD.replace('0x400', '0x000'))],
    ['does not name the unit', 'E_FLASH', without('unit ')],
    ['names another unit', 'E_FLASH', changed('unit ', 'unit 0')],
    ['says it is another unit', 'E_DEVICE', saying('this is another unit')],
  ]

  test.each(answers)('is no confirmation when the answer %s', async (_, stop, change) => {
    const r = await rig()
    const { accepted } = await accepting(r)
    wrongly(r, 'attach', change)
    await sending(r, () => r.session.echo.attach(accepted), ['attach'], stop)
    await silent(r, () => r.session.echo.status(), 'E_STATE', /not opened on this connection/)
    await silent(r, () => r.session.acceptWayBack(accepted, r.upload), 'E_STATE', /not opened on this connection/)
  })

  test('that failed takes the confirmation of the attach before it away', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    wrongly(r, 'attach', code(1))
    await sending(r, () => r.session.echo.attach(accepted), ['attach'], 'E_FLASH')
    await silent(r, () => r.session.echo.status(), 'E_STATE')
  })

  test('is confirmed for this connection only', async () => {
    const r = await rig()
    await opening(r)
    expect((await r.session.echo.status()).code).toBe(0)
    r.session.disconnected()
    await silent(r, () => r.session.echo.status(), 'E_LINK')
    await r.session.connect(r.soft.od)
    await silent(r, () => r.session.echo.status(), 'E_STATE', /not opened on this connection/)
    await silent(r, () => r.session.echo.verify('boot_a', PEB, SUM), 'E_STATE', /not opened on this connection/)
  })

  test('lets the flash be read without a permission', async () => {
    const r = await rig()
    await opening(r)
    expect((await r.session.echo.verify('boot_a', 258048, r.echo.volumes.boot_a as string)).code).toBe(0)
    expect(flashed(r.soft).at(-1)).toBe(`verify boot_a 258048 ${r.echo.volumes.boot_a}`)
  })
})

describe('the working copy before the flash is opened or written', () => {
  const GONE = /working copy of the backup is gone or changed/

  test('that was deleted stops the attach and voids everything', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    r.shelf.files.delete('backup.tar')
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_DISK', GONE)
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_SESSION')
  })

  test('that has another size stops the attach and voids everything', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    r.store.on.size = async (call) => ((await call()) as number) - 1
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_DISK', GONE)
    delete r.store.on.size
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_SESSION')
  })

  const spoils: [string, (r: Rig) => void][] = [
    ['was deleted', (r) => void r.shelf.files.delete('backup.tar')],
    ['has another size', (r) => void (r.store.on.size = async (call) => ((await call()) as number) + 1)],
  ]

  test.each(spoils)('that %s before the first write stops it', async (_, spoil) => {
    const r = await rig()
    const { permit } = await permitting(r)
    spoil(r)
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_DISK', GONE)
    expect(r.record.text).toBe('attached')
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_SESSION')
  })

  test('is not asked again once writing began', async () => {
    const r = await rig()
    const { permit } = await ready(r)
    await r.session.echo.write(permit, 'system_b', 'image')
    let asked = 0
    r.store.on.size = (call) => {
      asked++
      return call()
    }
    await r.session.echo.write(permit, 'boot_b', 'image')
    expect(asked).toBe(0)
  })
})

describe('the acceptance of the way back', () => {
  test('hands the list of the backup to the upload and sends its own hash of it', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    let list: Bytes | null = null
    await r.session.acceptWayBack(accepted, (given) => {
      list = given.slice()
      return r.upload(given)
    })
    const line = `${sha(utf8(`opendot-save ${r.echo.fingerprint}`))}\n`
    expect(new TextDecoder().decode(list as unknown as Bytes)).toBe([
      ...VOLUMES.map((name) => `${r.echo.volumes[name]}  ${name}.bin\n`), `${sha(utf8(line))}  unit\n`,
    ].join(''))
    expect(named(r.soft)).toEqual(['attach', 'status', ...VERIFIED, 'rollback factory', 'detach'])
    expect(flashed(r.soft).at(-2)).toBe(`rollback factory /run/od1/files/factory/sums ${sha(list as unknown as Bytes)}`)
    expect(r.state.attached).toBe(false)
    await silent(r, () => r.session.echo.status(), 'E_STATE', /not opened on this connection/)
  })

  test('needs the attach of this backup on this connection', async () => {
    const r = await rig()
    const first = await accepting(r)
    await silent(r, () => r.session.acceptWayBack(first.accepted, r.upload), 'E_STATE', /not opened on this connection/)
    await r.session.echo.attach(first.accepted)
    r.state.attached = false
    const second = await accepting(r)
    await silent(r, () => r.session.acceptWayBack(second.accepted, r.upload), 'E_STATE', /not opened on this connection/)
    await silent(r, () => r.session.permit(second.accepted), 'E_STATE', /did not accept the way back/)
  })

  const statuses: [string, Change][] = [
    ['ends with an error', code(1)],
    ['names a flash that is read only', changed('ro_mode 0', 'ro_mode 1')],
    ['names a slot record', changed('cache: no valid record, U-Boot starts slot a', 'cache: sequence 1, active a')],
    ['has no line for the cache', without('cache: ')],
    ['has no line for one volume', without(' persist upd_marker')],
    ['names a volume in an update', changed('volume 12 userdata upd_marker 0', 'volume 12 userdata upd_marker 1')],
    ['names a damaged volume', changed('volume 5 persist upd_marker 0 corrupted 0', 'volume 5 persist upd_marker 0 corrupted 1')],
  ]

  test.each(statuses)('stops when the status %s', async (_, change) => {
    const r = await rig()
    const { accepted } = await opening(r)
    wrongly(r, 'status', change)
    await sending(r, () => r.session.acceptWayBack(accepted, r.upload), ['status'], 'E_FLASHSTATE', /not in its factory state/)
  })

  test('stops when a rollback is open after the status', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    wrongly(r, 'status', (answer) => {
      r.state.rolling = 'system_b factory'
      return answer
    })
    await sending(r, () => r.session.acceptWayBack(accepted, r.upload), ['status'], 'E_STATE', /earlier check is still open/)
  })

  test.each(VOLUMES)('stops when %s does not hold what the backup holds', async (name) => {
    const r = await rig()
    const { accepted } = await opening(r)
    r.state.volumes[name] = SUM
    const upTo = VERIFIED.slice(0, VOLUMES.indexOf(name) + 1)
    await sending(r, () => r.session.acceptWayBack(accepted, r.upload), ['status', ...upTo], 'E_FLASHSTATE', new RegExp(`does not hold ${name}`))
  })

  test.each([
    ['ends with an error', code(1)],
    ['has another proof line', changed('upd_marker 0, corrupted 0', 'upd_marker 1, corrupted 0')],
    ['has no proof line', without('VERIFIED')],
  ])('stops when the answer to a verify %s', async (_, change) => {
    const r = await rig()
    const { accepted } = await opening(r)
    wrongly(r, 'verify', change, 'cache')
    await sending(r, () => r.session.acceptWayBack(accepted, r.upload), ['status', ...VERIFIED.slice(0, 5)], 'E_FLASHSTATE')
  })

  test('stops when the files for the way back cannot be uploaded', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    await sending(r, () => r.session.acceptWayBack(accepted, async () => {
      throw new Stop('E_SPACE', 'full')
    }), ['status', ...VERIFIED], 'E_SPACE')
  })

  const rollbacks: [string, Change][] = [
    ['ends with an error', code(1)],
    ['ends with no code', code(null)],
    ['gives no order', ordering()],
    ['gives the loaders in the other order', ordering(SWAPPED)],
    ['gives the order twice', ordering(ORDER, ORDER)],
    ['gives a second order', ordering(ORDER, SWAPPED)],
    ['gives an order with more at its end', ordering(`${ORDER}, more`)],
    ['knows no sound U-Boot', saying('neither uboot_a nor uboot_b is known to be sound, do not start from the NAND before the loader steps')],
    ['says so in other words', saying('REFUSED: neither uboot_a nor uboot_b')],
  ]

  test.each(rollbacks)('is none when the Echo %s', async (_, change) => {
    const r = await rig()
    const { accepted } = await opening(r)
    wrongly(r, 'rollback', change)
    await sending(r, () => r.session.acceptWayBack(accepted, r.upload), ['status', ...VERIFIED, 'rollback factory'], 'E_FLASH', /not accepted/)
    await restarted(r)
    await r.session.echo.attach(accepted)
    await silent(r, () => r.session.permit(accepted), 'E_STATE', /did not accept the way back/)
  })

  test.each([
    ['only the second loader is sound', false, true],
    ['neither loader is sound', false, false],
  ])('is none when %s, as the software Echo answers it like the script', async (_, a, b) => {
    const r = await rig()
    const { accepted } = await opening(r)
    r.state.sound = { uboot_a: a, uboot_b: b }
    await refused(r.session.acceptWayBack(accepted, r.upload), 'E_FLASH')
  })

  test('that was accepted before is forgotten when it is asked for again', async () => {
    const r = await rig()
    const { accepted } = await reopening(r)
    wrongly(r, 'rollback', code(1))
    await refused(r.session.acceptWayBack(accepted, r.upload), 'E_FLASH')
    await restarted(r, THIRD_BOOT)
    await r.session.echo.attach(accepted)
    await silent(r, () => r.session.permit(accepted), 'E_STATE', /did not accept the way back/)
  })

  test('counts although the flash could not be closed after it', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    wrongly(r, 'detach', code(1))
    await sending(r, () => r.session.acceptWayBack(accepted, r.upload), ['status', ...VERIFIED, 'rollback factory', 'detach'], 'E_FLASH', /could not be closed/)
    await restarted(r)
    await r.session.echo.attach(accepted)
    await r.session.permit(accepted)
  })
})

describe('the permission to write', () => {
  test('verifies every volume again and reads the working copy to its end', async () => {
    const r = await rig()
    const { accepted } = await reopening(r)
    const sent = named(r.soft).length
    let checked = 0
    r.store.on.check = (call) => {
      checked++
      return call()
    }
    await r.session.permit(accepted)
    expect(named(r.soft).slice(sent)).toEqual(VERIFIED)
    expect(checked).toBe(1)
  })

  test.each([false, undefined, null, 1, 'yes'])('a new start of the Echo that may have been from the flash (%s) voids everything', async (notFromFlash) => {
    const r = await rig()
    const { accepted } = await proving(r)
    r.restart(OTHER_BOOT)
    await r.session.connect(r.od, notFromFlash as boolean)
    await nothingAsked(r, () => r.session.permit(accepted), 'E_SESSION')
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_SESSION')
  })

  const late: [string, (r: Rig, accepted: Accepted) => Promise<unknown>][] = [
    ['the way back', (r, accepted) => r.session.acceptWayBack(accepted, r.upload)],
    ['the permission', (r, accepted) => r.session.permit(accepted)],
  ]

  test.each(late)('that is asked for %s after the step is outdated says to go back, not to do an earlier step', async (_, work) => {
    const r = await rig()
    const { accepted } = await accepting(r)
    r.session.flashStarted()
    await nothingAsked(r, () => work(r, accepted), 'E_SESSION')
  })

  test('is refused before the way back was accepted', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    await restarted(r)
    await r.session.echo.attach(accepted)
    await nothingAsked(r, () => r.session.permit(accepted), 'E_STATE', /did not accept the way back/)
  })

  test('is refused when the Echo was not started again', async () => {
    const r = await rig()
    const { accepted } = await proving(r)
    await r.session.echo.attach(accepted).catch(() => {})
    await nothingAsked(r, () => r.session.permit(accepted), 'E_STATE', /not started again/)
  })

  test('is refused when the flash was not opened again on the present connection', async () => {
    const r = await rig()
    const { accepted } = await proving(r)
    await restarted(r)
    await nothingAsked(r, () => r.session.permit(accepted), 'E_STATE', /not opened on this connection/)
  })

  test('is refused when a rollback is open', async () => {
    const r = await rig()
    const { accepted } = await reopening(r)
    r.state.rolling = 'system_b factory'
    await silent(r, () => r.session.permit(accepted), 'E_STATE', /earlier check is still open/)
  })

  test.each(VOLUMES)('is refused when %s changed', async (name) => {
    const r = await rig()
    const { accepted } = await reopening(r)
    r.state.volumes[name] = SUM
    await sending(r, () => r.session.permit(accepted), VERIFIED.slice(0, VOLUMES.indexOf(name) + 1), 'E_FLASHSTATE')
  })

  test('is refused when the working copy is damaged, and everything is void', async () => {
    const r = await rig()
    const { accepted } = await reopening(r)
    const stored = r.shelf.bytes('backup.tar')
    stored[5000] = (stored[5000] as number) ^ 1
    await sending(r, () => r.session.permit(accepted), VERIFIED, 'E_DISK', /working copy/)
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_SESSION')
  })

  test.each([
    ['another hash', { sha256: SUM }],
    ['another size', { size: 1 }],
  ])('is refused when the check of the working copy gives %s', async (_, change) => {
    const r = await rig()
    const { accepted } = await reopening(r)
    r.store.on.check = async (call) => ({ ...((await call()) as object), ...change })
    await sending(r, () => r.session.permit(accepted), VERIFIED, 'E_DISK', /working copy/)
  })

  test('lets nothing be written on a later connection', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    r.session.disconnected()
    await r.session.connect(r.soft.od)
    await r.session.echo.attach(accepted)
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_LINK')
  })

  test('lets nothing be written after an attach of this connection failed', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    wrongly(r, 'attach', code(1))
    await refused(r.session.echo.attach(accepted), 'E_FLASH')
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_STATE', /not opened on this connection/)
  })

  const repeated: [string, (r: Rig, accepted: Accepted) => Promise<unknown>][] = [
    ['the acceptance of the way back', (r, accepted) => r.session.acceptWayBack(accepted, r.upload)],
    ['the permission', (r, accepted) => r.session.permit(accepted)],
  ]

  test.each(repeated)('lets nothing be written after %s was repeated and failed', async (_, again) => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    wrongly(r, 'verify', code(1), 'boot_a')
    await refused(again(r, accepted), 'E_FLASHSTATE')
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_SESSION')
  })

  test('of two permissions only the later one counts', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    const later = await r.session.permit(accepted)
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_SESSION')
    await r.session.echo.untouched(later)
    await r.session.echo.access(later)
  })

  test('is asked for again after the flash was opened once more before the first write', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    await r.session.echo.attach(accepted)
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_SESSION')
    const next = await r.session.permit(accepted)
    await r.session.echo.untouched(next)
    await r.session.echo.access(next)
  })

  test('stays when the flash is opened once more after the first write', async () => {
    const r = await rig()
    const { permit, accepted } = await ready(r)
    await r.session.echo.write(permit, 'system_b', 'image')
    await r.session.echo.attach(accepted)
    await r.session.echo.write(permit, 'boot_b', 'image')
  })

  test('lets nothing be written after another backup was accepted and opened', async () => {
    const r = await rig()
    const { permit, recognised, file } = await permitting(r)
    await r.session.echo.attach(await r.session.accept(recognised, await chosen(file)))
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_STATE', /not opened on this connection/)
  })

  test('lets nothing be written to an Echo that started again under the page', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    r.state.boot = THIRD_BOOT
    await silent(r, () => r.session.echo.access(permit), 'E_LINK')
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_LINK')
  })
})

const overSerial = async (soft: SoftEcho) => {
  const state = { ready: Promise.resolve() as Promise<void>, hang: null as (() => boolean) | null, open: (): void => {} }
  let push: (data: Uint8Array) => void = () => {}
  const port = {
    open: async () => {},
    close: async () => {},
    addEventListener() {},
    removeEventListener() {},
    readable: new ReadableStream<Uint8Array>({ start: (controller) => void (push = (data) => controller.enqueue(data.slice())) }),
    writable: {
      getWriter: () => ({
        get ready() {
          return state.ready
        },
        write: async (data: Uint8Array) => {
          if (state.hang && new TextDecoder().decode(data).includes(' hello') && state.hang()) {
            state.hang = null
            state.ready = new Promise<void>((resolve) => (state.open = resolve))
          }
          await soft.port.send(data)
        },
        close: async () => {},
        releaseLock() {},
      }),
    },
  }
  soft.port.onData((data) => push(data))
  const serial = { requestPort: async () => port, addEventListener() {}, removeEventListener() {} }
  const od = new Od1(await openSerial(serial as unknown as Serial))
  return { od, state }
}

describe('a transport that is not ready for the bytes of a command', () => {
  const hellosInside = { attach: 2, write: 1 }

  test.each([
    ['attach', 'the lock is lost', (r: Rig) => r.locks.steal(), 'E_TAB'],
    ['attach', 'the connection is lost', (r: Rig) => r.session.disconnected(), 'E_LINK'],
    ['write', 'the lock is lost', (r: Rig) => r.locks.steal(), 'E_TAB'],
    ['write', 'the connection is lost', (r: Rig) => r.session.disconnected(), 'E_LINK'],
    ['write', 'a start from the flash was possible', (r: Rig) => r.session.flashStarted(), 'E_SESSION'],
  ] as const)('does not send the %s when meanwhile %s', async (stage, _, happen, stop) => {
    const r = await rig()
    const transport = await overSerial(r.soft)
    r.od = transport.od
    await r.session.connect(r.od)
    const use = stage === 'attach'
      ? await accepting(r).then(({ accepted }) => () => r.session.echo.attach(accepted))
      : await ready(r).then(({ permit }) => () => r.session.echo.write(permit, 'system_b', 'image'))
    let hellos = 0
    transport.state.hang = () => ++hellos === hellosInside[stage]
    const sent = flashed(r.soft).length
    const outcome = outcomeOf(use())
    await vi.waitFor(() => expect(transport.state.hang).toBeNull())
    await new Promise((resolve) => setTimeout(resolve, 20))
    await happen(r)
    expect(await soon(outcome)).toBe(stop)
    transport.state.open()
    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(flashed(r.soft).slice(sent)).toEqual([])
    expect((await transport.od.hello()).boot).toBeTruthy()
  })
})

describe('a transport that does not ask before it sends', () => {
  test('is found at the first command, so nothing is ever written over it', async () => {
    const r = await rig()
    const send = r.soft.port.send
    r.soft.port.send = (data) => send(data)
    const { accepted } = await accepting(r)
    await sending(r, () => r.session.echo.attach(accepted), ['attach'], 'E_STATE', /does not ask/)
    await silent(r, () => r.session.acceptWayBack(accepted, r.upload), 'E_STATE', /not opened on this connection/)
  })
})

describe('a port that does not take the bytes', () => {
  test('is lost for good, and nothing more is sent to it', async () => {
    let sends = 0
    const od = new Od1({
      send: async () => {
        sends++
        throw new Error('broken')
      },
      onData: () => {},
      onLost: () => {},
      close: async () => {},
    })
    await refused(od.hello(), 'E_LINK')
    await refused(od.hello(), 'E_LINK')
    expect(sends).toBe(1)
  })
})

describe('one command at a time', () => {
  type Work = (r: Rig) => Promise<{ first: () => Promise<unknown>; second: () => Promise<unknown> }>

  const works: [string, Work][] = [
    ['attach', async (r) => {
      const { accepted } = await accepting(r)
      return { first: () => r.session.echo.attach(accepted), second: () => r.session.echo.attach(accepted) }
    }],
    ['status beside an attach', async (r) => {
      const { accepted } = await opening(r)
      return { first: () => r.session.echo.attach(accepted), second: () => r.session.echo.status() }
    }],
    ['way back beside an attach', async (r) => {
      const { accepted } = await opening(r)
      return { first: () => r.session.echo.attach(accepted), second: () => r.session.acceptWayBack(accepted, r.upload) }
    }],
    ['permit beside an attach', async (r) => {
      const { accepted } = await reopening(r)
      return { first: () => r.session.echo.attach(accepted), second: () => r.session.permit(accepted) }
    }],
    ['write', async (r) => {
      const { permit } = await ready(r)
      const write = () => r.session.echo.write(permit, 'system_b', 'image')
      return { first: write, second: write }
    }],
    ['finish beside a write', async (r) => {
      const { permit, accepted } = await permitting(r)
      await writingAll(r, permit)
      return { first: () => r.session.echo.write(permit, 'boot_b', 'image'), second: () => r.session.finished(accepted) }
    }],
  ]

  test.each(works)('a second %s is refused while the first is under way, and is not queued', async (_, work) => {
    const r = await rig()
    const { first, second } = await work(r)
    const held = heldEcho(r, asks('flash'))
    const running = first()
    await held.reached
    const before = tried(r)
    expect(await soon(outcomeOf(second()))).toBe('E_BUSY')
    expect(tried(r)).toBe(before)
    held.release()
    await running
    expect(r.soft.asked.slice(before).filter(({ name }) => name === 'flash')).toEqual([])
  })

  test('a second step is refused while the first one is not yet talking to the Echo', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldVault(r, 'size')
    const running = r.session.echo.attach(accepted)
    await held.reached
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_BUSY')
    held.release()
    await running
  })

  test('a step that ended while the Echo still answers blocks the next one on the same connection', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldEcho(r, asks('flash'))
    const running = outcomeOf(r.session.echo.attach(accepted))
    await held.reached
    await r.session.reseal(unitFiles(2))
    expect(await soon(running)).toBe('E_SESSION')
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_BUSY')
    held.release()
    await vi.waitFor(async () => expect(await outcomeOf(r.session.echo.attach(accepted))).toBe('E_SESSION'))
  })

  test('a note that is still being written when its step ended blocks the next one until it is through', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldRecord(r)
    const running = outcomeOf(r.session.echo.attach(accepted))
    await held.reached
    r.session.disconnected()
    expect(await soon(running)).toBe('E_LINK')
    await r.session.connect(r.soft.od)
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_BUSY')
    held.release()
    await tick()
    expect(r.record.writes).toEqual(['attached'])
    expect(r.session.phase()).toBe('attached')
    await r.session.echo.attach(accepted)
  })

  test('close frees the lock only after the pending note', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldRecord(r)
    const running = outcomeOf(r.session.echo.attach(accepted))
    await held.reached
    const closing = r.session.close()
    await tick()
    expect(await soon(running)).toBe('E_TAB')
    expect(r.locks.held()).toBe(true)
    held.release()
    await closing
    await tick()
    expect(r.locks.held()).toBe(false)
  })

  test('close frees the lock when the pending note failed', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldRecord(r)
    const running = outcomeOf(r.session.echo.attach(accepted))
    await held.reached
    r.record.broken = true
    const closing = r.session.close()
    held.release()
    await closing
    await tick()
    expect(r.locks.held()).toBe(false)
    expect(await running).toBe('E_TAB')
  })

  test('a lost link of a command ends this connection although the Echo would still answer', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    vi.spyOn(r.soft.od, 'flash').mockRejectedValueOnce(new LinkLost())
    await refused(r.session.echo.access(permit), 'E_LINK')
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_LINK')
    await r.session.connect(r.soft.od)
    await nothingAsked(r, () => r.session.echo.access(permit), 'E_LINK')
    await r.session.echo.attach(accepted)
  })

  test('a lost link while the identity block is read ends this connection too', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    vi.spyOn(r.soft.od, 'nand').mockRejectedValueOnce(new LinkLost())
    await silent(r, () => r.session.echo.attach(accepted), 'E_LINK')
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_LINK')
  })

  test('a step that was refused for want of a connection does not end the one that is being made', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    r.session.disconnected()
    const held = heldEcho(r, asks('hello'))
    const connecting = r.session.connect(r.soft.od)
    await held.reached
    await refused(r.session.echo.attach(accepted), 'E_LINK')
    held.release()
    await connecting
    await r.session.echo.attach(accepted)
  })

  test('a lost link of an old step leaves the new connection alone', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const gate = deferred()
    vi.spyOn(r.soft.od, 'flash').mockImplementationOnce(async () => {
      await gate.closed
      throw new LinkLost()
    })
    const running = outcomeOf(r.session.echo.attach(accepted))
    await vi.waitFor(() => expect(r.soft.od.flash).toHaveBeenCalled())
    r.session.disconnected()
    const fresh = knownSoft(r.echo)
    fresh.state.boot = BOOT
    await r.session.connect(fresh.soft.od)
    expect(await soon(running)).toBe('E_LINK')
    gate.open()
    await tick()
    await r.session.echo.attach(accepted)
  })

  test('the upload counts as talking to the Echo', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    const held = heldAnswer(() => '/run/od1/files/factory/sums')
    const running = outcomeOf(r.session.acceptWayBack(accepted, held.ask))
    await held.reached
    await r.session.reseal(unitFiles(2))
    expect(await soon(running)).toBe('E_SESSION')
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_BUSY')
    held.release()
  })

  test('nothing of a newer reading is left to an accepted backup of before', async () => {
    const r = await rig()
    const { accepted } = await opening(r)
    await takingAgain(r)
    await nothingAsked(r, () => r.session.echo.status(), 'E_SESSION')
    await nothingAsked(r, () => r.session.echo.attach(accepted), 'E_SESSION')
  })

  test('the size of the working copy is asked before the flash is opened', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldVault(r, 'size')
    const before = tried(r)
    const running = r.session.echo.attach(accepted)
    await held.reached
    expect(tried(r)).toBe(before)
    held.release()
    await running
  })

  test('the attach is noted before it is sent', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldRecord(r)
    const running = r.session.echo.attach(accepted)
    await held.reached
    expect(flashed(r.soft)).toEqual([])
    held.release()
    await running
  })

  test('a job that runs is not interrupted by the steps', async () => {
    const r = await rig()
    await opening(r)
    r.state.job = 'running'
    await silent(r, () => r.session.echo.status(), 'E_BUSY')
  })
})

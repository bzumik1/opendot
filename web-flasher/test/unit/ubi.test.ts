import { describe, expect, test } from 'vitest'
import { hex, padded, sha, view } from '../../src/core/bytes'
import { LEB, plan } from '../../src/core/plan'
import { chooseUbi, compareIdme, contested, imageLength, otherImage, pebOf, readVolume, scanUbi, RAW_PEB } from '../../src/core/ubi'
import { squashfs } from './vectors'
import { LAYOUT, dumpOf, idOf, layoutPebs, padLeb, peb, source, toRaw, volumeTable, type Block } from './ubi-image'

const block = (volume: string, lnum: number, sqnum: bigint, fill: number, extra: Partial<Block> = {}): Block => ({
  volume: idOf(volume), lnum, sqnum, data: new Uint8Array(1000).fill(fill), ...extra,
})

const expectedHash = (fill: number | null): string => {
  const data = padded(LEB * 1)
  if (fill !== null) data.fill(fill, 0, 1000)
  return sha(data)
}

const blankVolume = (name: string, first: Uint8Array): string => {
  const lebs = plan.volumes.find((volume) => volume.name === name)?.lebs as number
  const hash = sha(Uint8Array.from({ length: 0 }))
  void hash
  const whole = padded(lebs * LEB)
  whole.set(first)
  return sha(whole)
}

describe('UBI extraction', () => {
  test('a good dump is read and the volume hash matches', async () => {
    const raw = dumpOf(7, [block('idme_nand', 0, 10n, 0x11)])
    const map = await scanUbi(source(raw))
    expect(map.imageSeq).toBe(7)
    expect(map.ignored).toBe(0)
    const out = await readVolume(source(raw), map, 'idme_nand')
    expect(out.sha256).toBe(expectedHash(0x11))
    expect(out.used).toBe(1000)
    expect((await readVolume(source(raw), map, 'misc')).used).toBe(0)
    expect(pebOf(map, 'idme_nand', 0)).toBe(2)
  })

  test('a block with a bad header checksum is ignored', async () => {
    const raw = toRaw([...layoutPebs(7), peb(7, block('idme_nand', 0, 10n, 0x11), { badEc: true })])
    const map = await scanUbi(source(raw))
    expect(map.ignored).toBe(1)
    expect((await readVolume(source(raw), map, 'idme_nand')).used).toBe(0)
    const bad = toRaw([...layoutPebs(7), peb(7, block('idme_nand', 0, 10n, 0x11, { badHeader: true }))])
    expect((await scanUbi(source(bad))).ignored).toBe(1)
  })

  test('two blocks with the same sequence number are refused', async () => {
    const raw = dumpOf(7, [block('idme_nand', 0, 10n, 0x11), block('idme_nand', 0, 10n, 0x22)])
    await expect(scanUbi(source(raw))).rejects.toThrow('same sequence number')
  })

  test('a duplicate LEB takes the higher sequence number', async () => {
    for (const order of [[10n, 11n], [11n, 10n]]) {
      const raw = dumpOf(7, [block('idme_nand', 0, order[0] as bigint, order[0] === 11n ? 0x22 : 0x11), block('idme_nand', 0, order[1] as bigint, order[1] === 11n ? 0x22 : 0x11)])
      const map = await scanUbi(source(raw))
      expect((await readVolume(source(raw), map, 'idme_nand')).sha256).toBe(expectedHash(0x22))
    }
  })

  test('a newer copy with a bad data checksum loses to the older block', async () => {
    const raw = dumpOf(7, [block('idme_nand', 0, 10n, 0x11), block('idme_nand', 0, 11n, 0x22, { copy: true, badDataCrc: true })])
    const map = await scanUbi(source(raw))
    expect((await readVolume(source(raw), map, 'idme_nand')).sha256).toBe(expectedHash(0x11))
  })

  test('a newer copy with a good data checksum wins, and an older bad copy never does', async () => {
    const good = dumpOf(7, [block('idme_nand', 0, 10n, 0x11), block('idme_nand', 0, 11n, 0x22, { copy: true })])
    expect((await readVolume(source(good), await scanUbi(source(good)), 'idme_nand')).sha256).toBe(expectedHash(0x22))
    const old = dumpOf(7, [block('idme_nand', 0, 10n, 0x11, { copy: true, badDataCrc: true }), block('idme_nand', 0, 11n, 0x22)])
    expect((await readVolume(source(old), await scanUbi(source(old)), 'idme_nand')).sha256).toBe(expectedHash(0x22))
  })

  test('an uncorrectable ECC error in a used block is refused', async () => {
    const raw = dumpOf(7, [block('idme_nand', 0, 10n, 0x11)])
    await expect(scanUbi(source(raw), [2 * 262144 + 100])).rejects.toThrow('without errors')
    await expect(scanUbi(source(raw), [0])).rejects.toThrow('without errors')
    await expect(scanUbi(source(raw), [9 * 262144])).resolves.toBeTruthy()
  })

  test('a dump without a UBI image, or without its volume table, is refused', async () => {
    await expect(scanUbi(source(new Uint8Array(4 * RAW_PEB).fill(0xff)))).rejects.toThrow('no UBI image')
    const cut = toRaw([peb(7, block('idme_nand', 0, 10n, 0x11))])
    await expect(scanUbi(source(cut))).rejects.toThrow('no valid volume table')
  })

  test('a truncated dump loses the volume table', async () => {
    const raw = dumpOf(7, [block('idme_nand', 0, 10n, 0x11)])
    const half = raw.subarray(2 * RAW_PEB)
    await expect(scanUbi(source(half))).rejects.toThrow('no valid volume table')
    const short = raw.subarray(0, Math.floor(RAW_PEB * 1.5))
    await expect(scanUbi(source(short))).resolves.toBeTruthy()
  })

  test('two images in one dump are refused', async () => {
    const raw = toRaw([...layoutPebs(7), peb(8, block('idme_nand', 0, 10n, 0x11))])
    await expect(scanUbi(source(raw))).rejects.toThrow('two different UBI images')
  })

  test('a volume table with a bad checksum, or two different tables, is refused', async () => {
    const table = volumeTable()
    table[5] = (table[5] as number) ^ 1
    await expect(scanUbi(source(toRaw(layoutPebs(7, table))))).rejects.toThrow('no valid volume table')
    const other = volumeTable([{ id: idOf('misc'), patch: (record) => view(record).setUint32(0, 2) }])
    const mixed = toRaw([peb(7, { volume: LAYOUT, lnum: 0, sqnum: 1n, data: volumeTable() }), peb(7, { volume: LAYOUT, lnum: 1, sqnum: 2n, data: other })])
    await expect(scanUbi(source(mixed))).rejects.toThrow('differ')
  })

  test('an unknown volume, an unexpected size and an interrupted update are refused', async () => {
    const renamed = volumeTable([{ id: idOf('misc'), patch: (record) => record.set(new TextEncoder().encode('xxxx'), 16) }])
    await expect(scanUbi(source(toRaw(layoutPebs(7, renamed))))).rejects.toThrow('is not the one this kit knows')
    const small = volumeTable([{ id: idOf('cache'), patch: (record) => view(record).setUint32(0, 19) }])
    await expect(scanUbi(source(toRaw(layoutPebs(7, small))))).rejects.toThrow('is not the one this kit knows')
    const updating = volumeTable([{ id: idOf('cache'), patch: (record) => { record[13] = 1 } }])
    await expect(scanUbi(source(toRaw(layoutPebs(7, updating))))).rejects.toThrow('interrupted')
    const extra = volumeTable([{ id: 40, patch: (record) => view(record).setUint32(0, 1) }])
    await expect(scanUbi(source(toRaw(layoutPebs(7, extra))))).rejects.toThrow()
  })

  test('a block beyond the end of its volume is refused', async () => {
    const raw = dumpOf(7, [block('misc', 1, 10n, 0x11)])
    await expect(scanUbi(source(raw))).rejects.toThrow('too long')
  })

  test('image lengths follow the volume kind', () => {
    const fit = new Uint8Array(4096)
    fit.set([0xd0, 0x0d, 0xfe, 0xed])
    view(fit).setUint32(4, 5000)
    expect(imageLength('boot_a', fit, 4000)).toBe(5000)
    expect(imageLength('boot_a', fit, 4097 + 4096 * 3)).toBe(Math.ceil((4097 + 4096 * 3) / 4096) * 4096)
    expect(() => imageLength('boot_a', new Uint8Array(4096), 10)).toThrow('no FIT')
    expect(imageLength('uboot_a', fit, 10)).toBe(4 * LEB)
    expect(imageLength('system_a', squashfs(5000, 8192, 3, 3), 8192)).toBe(8192)
    expect(() => imageLength('system_a', squashfs(5000, 8192, 3, 3), 9000)).toThrow('more than its SquashFS')
  })

  test('the idme binding sees same, moved and different', () => {
    const before = peb(7, block('idme_nand', 0, 10n, 0x11))
    const raw = (data: Uint8Array): Uint8Array => toRaw([data])
    expect(compareIdme(raw(before), raw(before))).toBe('same')
    expect(compareIdme(raw(before), raw(peb(7, block('idme_nand', 0, 11n, 0x22))))).toBe('different')
    expect(compareIdme(raw(before), raw(peb(9, block('idme_nand', 0, 10n, 0x11))))).toBe('different')
    expect(compareIdme(raw(before), raw(peb(7, block('cache', 0, 11n, 0x11))))).toBe('moved')
    expect(compareIdme(raw(before), new Uint8Array(RAW_PEB).fill(0xff))).toBe('moved')
  })

  test('an identity block counts only while the checksum of its volume header is right', () => {
    const before = peb(7, block('idme_nand', 0, 10n, 0x11))
    const at = view(before).getUint32(16)
    const spoilt = before.slice()
    spoilt[at + 13] = (spoilt[at + 13] as number) ^ 1
    expect(compareIdme(toRaw([before]), toRaw([spoilt]))).toBe('moved')
  })

  test('another image of the flash is told only by whole first headers', () => {
    const [mine, theirs] = [7, 9].map((image) => peb(image, block('idme_nand', 0, 10n, 0x11))) as [Uint8Array, Uint8Array]
    const spoilt = theirs.slice()
    spoilt[60] = (spoilt[60] as number) ^ 1
    expect(otherImage(toRaw([mine]), toRaw([theirs]))).toBe(true)
    expect(otherImage(toRaw([mine]), toRaw([mine]))).toBe(false)
    expect(otherImage(toRaw([mine]), toRaw([spoilt]))).toBe(false)
    expect(otherImage(toRaw([spoilt]), toRaw([mine]))).toBe(false)
    expect(otherImage(toRaw([mine]), new Uint8Array(RAW_PEB).fill(0xff))).toBe(false)
  })

  test('an identity block that is cut off is not compared', () => {
    const whole = toRaw([peb(7, block('idme_nand', 0, 10n, 0x11))])
    for (const short of [new Uint8Array(0), whole.subarray(0, RAW_PEB - 1)]) {
      expect(() => compareIdme(whole, short)).toThrow('cut off')
      expect(() => compareIdme(short, whole)).toThrow('cut off')
    }
  })

  test('helper hashes agree', () => {
    expect(blankVolume('misc', new Uint8Array(0))).toBe(sha(padded(LEB)))
    expect(hex(padLeb(new Uint8Array(1)).subarray(0, 2))).toBe('00ff')
  })
})

describe('the copy that the Echo may read', () => {
  const at = { vidAt: 2048 }
  const real = (volume: string, sqnum: bigint, extra: Partial<Block> = {}): Uint8Array => peb(7, block(volume, 0, sqnum, 0x11, extra), at)
  const table = (sqnum: bigint, lnum = 0, options = {}): Uint8Array => peb(7, { volume: LAYOUT, lnum, sqnum, data: volumeTable() }, { ...at, ...options })
  const judgedAlone = ['misc', 'idme_nand', 'uboot_a', 'uboot_b', 'tee1', 'tee2', 'scp_a', 'scp_b', 'mcupm_a', 'mcupm_b']
  const found = async (blocks: Uint8Array[], saved: string[] = [], ecc: number[] = []): Promise<string[]> => {
    const image = source(toRaw([table(1n, 0), table(2n, 1), ...blocks]))
    return contested(image, await chooseUbi(image), saved, ecc)
  }
  const newer = (volume: string, extra: Partial<Block> = {}): Uint8Array => peb(7, block(volume, 0, 20n, 0x22, extra), { ...at, badEc: true })

  test('ordinary leftovers are not contested', async () => {
    expect(
      await found(
        [
          real('boot_a', 10n),
          real('boot_a', 5n),
          real('boot_a', 30n, { copy: true, badDataCrc: true }),
          real('misc', 10n, { copy: true, badDataCrc: true }),
          real('misc', 11n),
          real('system_a', 10n),
          real('system_a', 11n, { copy: true }),
        ],
        ['boot_a', 'system_a'],
      ),
    ).toEqual([])
  })

  test('a newer copy with a damaged erase header is contested where it counts', async () => {
    const blocks = [real('boot_a', 10n), newer('boot_a')]
    expect(await found(blocks, ['boot_a'])).toEqual(['boot_a'])
    expect(await found(blocks)).toEqual([])
    for (const name of judgedAlone) expect(await found([real(name, 10n), newer(name)]), name).toEqual([name])
    expect(await found([real('persist', 10n), newer('persist')])).toEqual([])
    expect(await found([table(20n, 0, { badEc: true })])).toEqual(['volume-table'])
    expect(await found([table(20n, 1, { badEc: true })])).toEqual(['volume-table'])
  })

  test('a single copy with a damaged erase header is contested', async () => {
    expect(await found([newer('misc')])).toEqual(['misc'])
  })

  test('a whole copy wins over a damaged one, then the higher number', async () => {
    expect(await found([real('misc', 30n, { copy: true, badDataCrc: true }), newer('misc')])).toEqual(['misc'])
    expect(await found([real('misc', 10n), newer('misc', { copy: true, badDataCrc: true })])).toEqual([])
    expect(await found([real('misc', 10n), newer('misc', { copy: true })])).toEqual(['misc'])
    expect(await found([real('misc', 30n), newer('misc')])).toEqual([])
  })

  test('two copies with the same number are contested in either order', async () => {
    for (const name of ['misc', 'boot_a']) {
      const blocks = [real(name, 20n), newer(name)]
      expect(await found(blocks, ['boot_a']), name).toEqual([name])
      expect(await found([...blocks].reverse(), ['boot_a']), name).toEqual([name])
    }
    expect(await found([table(1n, 0, { badEc: true })])).toEqual(['volume-table'])
    expect(await found([real('persist', 20n), newer('persist')])).toEqual([])
  })

  test('a block with a damaged volume header does not count', async () => {
    expect(await found([real('misc', 10n), newer('misc', { badHeader: true })])).toEqual([])
  })

  test('data that no volume header names makes the backup uncertain', async () => {
    const { peb: size, page } = plan.limits
    const header = 2 * size
    const [second, last] = [header + page, header + size - page]
    const used = (extra: Partial<Block> = {}, badEc = false): Uint8Array => peb(7, block('persist', 0, 20n, 0x22, extra), { ...at, badEc })
    const begun = peb(7, block('persist', 0, 20n, 0xff, { badHeader: true }), at)
    const unnamed = ((data) => data.fill(0xff, 2048, 2112))(used())
    const wiped = used().fill(0xff, 0, page)
    const bad = { badHeader: true }
    const free = peb(7, null, at)
    const cases: [string, Uint8Array, number[], string[]][] = [
      ['whole', used(), [], []],
      ['volume header', used(bad), [], ['unnamed-data']],
      ['begun', begun, [], []],
      ['begun, unread header', begun, [header], []],
      ['begun, unread data', begun, [last], ['unread-block']],
      ['unread data', used(bad), [second], ['unread-block']],
      ['erase header', used({}, true), [], []],
      ['both', used(bad, true), [], []],
      ['both, unread', used(bad, true), [header], ['unread-block']],
      ['no volume header', unnamed, [], []],
      ['no header, unread', unnamed, [header], ['unnamed-data']],
      ['free', free, [], []],
      ['free, unread', free, [header], []],
      ['read as blank', wiped, [header], ['unread-block']],
      ['another block', used(), [header - page, header + size], []],
      ['unread header', used(bad), [header], ['unnamed-data']],
      ['unread block', used(bad), [header, last], ['unread-block']],
    ]
    for (const [name, data, ecc, names] of cases) expect(await found([data], [], ecc), name).toEqual(names)
  })

  test('data without a volume header is told together with a contested volume', async () => {
    const blocks = [real('misc', 10n), newer('misc'), peb(7, block('cache', 0, 9n, 0x33, { badHeader: true }), at)]
    expect(await found(blocks)).toEqual(['unnamed-data', 'misc'])
  })
})

import { crcRaw, hasher, hex, padded, view, type Bytes } from './bytes'
import { fdtSize, isFit } from './fdt'
import { LEB, plan } from './plan'
import { squashfsLength } from './record'

const { peb: PEB, page: PAGE, oob: OOB } = plan.limits
const PAGES = PEB / PAGE
export const RAW_PAGE = PAGE + OOB
export const RAW_PEB = PAGES * RAW_PAGE
const LAYOUT = 0x7fffefff
const VID_AT = 2048
const EC_MAGIC = '5542492301'
const VID_MAGIC = '5542492101'
export const UNNAMED = 'unnamed-data'
const UNREAD = 'unread-block'
const JUDGED = ['misc', 'idme_nand', 'uboot_a', 'uboot_b', 'tee1', 'tee2', 'scp_a', 'scp_b', 'mcupm_a', 'mcupm_b']

export interface RawSource {
  pebs: number
  read(offset: number, length: number): Promise<Uint8Array>
}

interface Leb {
  peb: number
  sqnum: bigint
}

export interface UbiMap {
  imageSeq: number
  volumes: Map<number, Map<number, Leb>>
  ignored: number
}

const strip = (raw: Uint8Array): Bytes => {
  if (raw.length < RAW_PEB) throw new Error('a raw block is cut off')
  const out = new Uint8Array(PEB)
  for (let page = 0; page < PAGES; page++) {
    out.set(raw.subarray(page * RAW_PAGE, page * RAW_PAGE + PAGE), page * PAGE)
  }
  return out
}

const headerOk = (data: Uint8Array): boolean => crcRaw(data.subarray(0, 60)) === view(data).getUint32(60)

const readLeb = async (source: RawSource, peb: number): Promise<Bytes> =>
  strip(await source.read(peb * RAW_PEB, RAW_PEB)).subarray(PEB - LEB)

const whole = (header: Uint8Array, data: Uint8Array): boolean => {
  const size = view(header).getUint32(20)
  return header[6] === 0 || (size <= data.length && crcRaw(data.subarray(0, size)) === view(header).getUint32(32))
}

export const chooseUbi = async (source: RawSource): Promise<UbiMap> => {
  const volumes = new Map<number, Map<number, Leb>>()
  let imageSeq: number | null = null
  let ignored = 0
  for (let peb = 0; peb < source.pebs; peb++) {
    const page = (await source.read(peb * RAW_PEB, PAGE)).subarray(0, PAGE)
    if (page.every((byte) => byte === 0xff)) continue
    const ec = page.subarray(0, 64)
    if (hex(ec.subarray(0, 5)) !== EC_MAGIC || !headerOk(ec)) {
      ignored++
      continue
    }
    const vidOffset = view(ec).getUint32(16)
    if (view(ec).getUint32(20) !== PEB - LEB || vidOffset < 64 || vidOffset + 64 > PEB - LEB) {
      throw new Error('this UBI has another layout')
    }
    const seq = view(ec).getUint32(24)
    if (imageSeq !== null && imageSeq !== seq) throw new Error('the dump holds two different UBI images')
    imageSeq = seq
    const vid = page.subarray(vidOffset, vidOffset + 64)
    if (vid.every((byte) => byte === 0xff)) continue
    if (hex(vid.subarray(0, 5)) !== VID_MAGIC || !headerOk(vid)) {
      ignored++
      continue
    }
    const at = view(vid)
    const volume = at.getUint32(8)
    const lnum = at.getUint32(12)
    const sqnum = at.getBigUint64(40)
    if (volume !== LAYOUT && !plan.volumes.some((entry) => entry.id === volume)) {
      if (vid[7] === 5) throw new Error('the dump holds an unknown internal volume')
      ignored++
      continue
    }
    const lebs = volumes.get(volume) ?? new Map<number, Leb>()
    volumes.set(volume, lebs)
    const other = lebs.get(lnum)
    if (other) {
      if (other.sqnum === sqnum) throw new Error('two blocks have the same sequence number')
      const candidate = other.sqnum > sqnum ? other.peb : peb
      const raw = strip(await source.read(candidate * RAW_PEB, RAW_PEB))
      if ((candidate === peb) !== whole(raw.subarray(vidOffset, vidOffset + 64), raw.subarray(PEB - LEB))) continue
    }
    lebs.set(lnum, { peb, sqnum })
  }
  if (imageSeq === null) throw new Error('the dump holds no UBI image')
  return { imageSeq, volumes, ignored }
}

export const checkUbi = async (source: RawSource, map: UbiMap, eccOffsets: number[] = []): Promise<void> => {
  const damaged = new Set(eccOffsets.map((offset) => Math.floor(offset / PEB)))
  for (const [id, lebs] of map.volumes) {
    for (const [lnum, leb] of lebs) {
      if (damaged.has(leb.peb)) throw new Error(`block ${lnum} of volume ${id} could not be read without errors`)
    }
  }
  await checkVolumeTable(source, map)
}

export const scanUbi = async (source: RawSource, eccOffsets: number[] = []): Promise<UbiMap> => {
  const map = await chooseUbi(source)
  await checkUbi(source, map, eccOffsets)
  return map
}

const blank = (data: Uint8Array): boolean => data.every((byte) => byte === 0xff)

export const nameless = async (page: Uint8Array, unread: { headers: boolean; data: boolean }, data: () => Promise<Uint8Array>): Promise<string | null> => {
  const counted = hex(page.subarray(0, 5)) === EC_MAGIC && headerOk(page)
  if (!unread.headers && (!counted || blank(page.subarray(VID_AT, VID_AT + 64)))) return null
  if (!unread.data && blank(await data())) return null
  return counted && !unread.data ? UNNAMED : UNREAD
}

export const contested = async (source: RawSource, map: UbiMap, saved: readonly string[], eccOffsets: number[] = []): Promise<string[]> => {
  const copies = new Map<string, Leb & { whole: boolean }>()
  const numbers = new Set<string>()
  const doubled = new Set<string>()
  const found = new Set<string>()
  for (let peb = 0; peb < source.pebs; peb++) {
    const page = (await source.read(peb * RAW_PEB, PAGE)).subarray(0, PAGE)
    const header = page.subarray(VID_AT, VID_AT + 64)
    if (hex(header.subarray(0, 5)) !== VID_MAGIC || !headerOk(header)) {
      const unread = (from: number, to: number): boolean => eccOffsets.some((at) => at >= peb * PEB + from && at < peb * PEB + to)
      const name = await nameless(page, { headers: unread(0, PEB - LEB), data: unread(PEB - LEB, PEB) }, () => readLeb(source, peb))
      if (name) found.add(name)
      continue
    }
    const at = view(header)
    const key = `${at.getUint32(8)}/${at.getUint32(12)}`
    const copy = { peb, sqnum: at.getBigUint64(40), whole: header[6] === 0 || whole(header, await readLeb(source, peb)) }
    const number = `${key}/${copy.sqnum}`
    if (numbers.has(number)) doubled.add(key)
    numbers.add(number)
    const have = copies.get(key)
    if (!have || (copy.whole === have.whole ? copy.sqnum > have.sqnum : copy.whole)) copies.set(key, copy)
  }
  const differs = (id: number, lebs: number): boolean =>
    Array.from({ length: lebs }, (_, lnum) => lnum).some((lnum) => {
      const key = `${id}/${lnum}`
      return doubled.has(key) || copies.get(key)?.peb !== map.volumes.get(id)?.get(lnum)?.peb
    })
  const volumes = plan.volumes
    .filter(({ id, name, lebs }) => (JUDGED.includes(name) || saved.includes(name)) && differs(id, lebs))
    .map(({ name }) => name)
  return [...[UNNAMED, UNREAD].filter((name) => found.has(name)), ...(differs(LAYOUT, 2) ? ['volume-table'] : []), ...volumes]
}

const RECORD = 172

const checkVolumeTable = async (source: RawSource, map: UbiMap): Promise<void> => {
  const layout = map.volumes.get(LAYOUT)
  const tables: Bytes[] = []
  for (const lnum of [0, 1]) {
    const leb = layout?.get(lnum)
    if (!leb) continue
    const table = (await readLeb(source, leb.peb)).subarray(0, 128 * RECORD)
    let good = true
    for (let i = 0; i < 128 && good; i++) {
      const record = table.subarray(i * RECORD, (i + 1) * RECORD)
      good = crcRaw(record.subarray(0, RECORD - 4)) === view(record).getUint32(RECORD - 4)
    }
    if (good) tables.push(table)
  }
  if (tables.length === 2 && hex(tables[0] as Bytes) !== hex(tables[1] as Bytes)) {
    throw new Error('the two volume tables differ')
  }
  const table = tables[0]
  if (!table) throw new Error('the dump holds no valid volume table')
  let count = 0
  for (let id = 0; id < 128; id++) {
    const record = view(table.subarray(id * RECORD, (id + 1) * RECORD))
    if (record.getUint32(0) === 0) continue
    count++
    const entry = plan.volumes.find((volume) => volume.id === id)
    const length = record.getUint16(14)
    let name = ''
    for (let i = 0; i < Math.min(length, 127); i++) name += String.fromCharCode(record.getUint8(16 + i))
    if (
      !entry || name !== entry.name || record.getUint32(0) !== entry.lebs || record.getUint32(4) !== 1 ||
      record.getUint32(8) !== 0 || record.getUint8(12) !== 1
    ) {
      throw new Error(`volume ${id} is not the one this kit knows`)
    }
    if (record.getUint8(13) !== 0) throw new Error(`an update of ${entry.name} was interrupted`)
  }
  if (count !== plan.volumes.length) throw new Error('this UBI has another number of volumes')
  for (const [id, lebs] of map.volumes) {
    const entry = plan.volumes.find((volume) => volume.id === id)
    if (entry && [...lebs.keys()].some((lnum) => lnum >= entry.lebs)) throw new Error(`${entry.name} is too long`)
  }
}

export interface VolumeHash {
  sha256: string
  used: number
}

export const readVolume = async (
  source: RawSource,
  map: UbiMap,
  name: string,
  sink?: (data: Bytes) => Promise<void>,
): Promise<VolumeHash> => {
  const entry = plan.volumes.find((volume) => volume.name === name)
  if (!entry) throw new Error(`no volume ${name}`)
  const lebs = map.volumes.get(entry.id)
  const hash = hasher()
  const blank = padded(LEB)
  let used = 0
  for (let lnum = 0; lnum < entry.lebs; lnum++) {
    const leb = lebs?.get(lnum)
    const data = leb ? await readLeb(source, leb.peb) : blank
    hash.update(data)
    if (leb) {
      let last = data.length
      while (last > 0 && data[last - 1] === 0xff) last--
      if (last > 0) used = lnum * LEB + last
    }
    if (sink) await sink(data)
  }
  return { sha256: hex(hash.digest()), used }
}

export const pebOf = (map: UbiMap, name: string, lnum: number): number | undefined =>
  map.volumes.get(plan.volumes.find((volume) => volume.name === name)?.id ?? -1)?.get(lnum)?.peb

export const imageLength = (name: string, head: Uint8Array, used: number): number => {
  const total = plan.volumes.find((volume) => volume.name === name)
  if (!total) throw new Error(`no volume ${name}`)
  const size = total.lebs * LEB
  if (name.startsWith('uboot_') || name === 'cache') return size
  if (name.startsWith('system_')) {
    const length = squashfsLength(head)
    if (length > size || used > length) throw new Error(`${name} holds more than its SquashFS image`)
    return length
  }
  if (!isFit(head)) throw new Error(`${name} holds no FIT`)
  return Math.min(size, Math.max(Math.ceil(used / PAGE) * PAGE, fdtSize(head)))
}

export type IdmeCheck = 'same' | 'moved' | 'different'

const headed = (block: Uint8Array): boolean => hex(block.subarray(0, 4)) === '55424923' && headerOk(block.subarray(0, 64))

const imageOf = (block: Uint8Array): number => view(block).getUint32(24)

export const otherImage = (dump: Uint8Array, now: Uint8Array): boolean => {
  const [before, after] = [strip(dump), strip(now)]
  return headed(before) && headed(after) && imageOf(before) !== imageOf(after)
}

export const compareIdme = (dump: Uint8Array, now: Uint8Array): IdmeCheck => {
  const before = strip(dump)
  const after = strip(now)
  if (!headed(after)) return 'moved'
  if (imageOf(after) !== imageOf(before)) return 'different'
  const at = view(after).getUint32(16)
  if (at < 64 || at + 64 > PEB - LEB) return 'different'
  const vid = after.subarray(at, at + 64)
  const same = hex(vid.subarray(0, 4)) === '55424921' && headerOk(vid)
  const id = plan.volumes.find((volume) => volume.name === 'idme_nand')?.id
  if (!same || view(vid).getUint32(8) !== id) return 'moved'
  return hex(after.subarray(PEB - LEB)) === hex(before.subarray(PEB - LEB)) ? 'same' : 'different'
}

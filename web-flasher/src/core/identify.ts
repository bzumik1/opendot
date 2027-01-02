import { firstCopy } from './bl2'
import { concat, crcRaw, equal, hasher, hex, padded, sha, utf8, view, type Bytes } from './bytes'
import { antiRollback } from './fdt'
import type { Manifest } from './journal'
import { plan, type Plan } from './plan'
import { decodeRecord } from './record'
import { Stop } from './stop'
import { nameless, pebOf, readVolume, scanUbi, type RawSource, type UbiMap } from './ubi'

const TABLE_ID = 0x7fffefff
const RECORD = 172
const RECORDS = 128
const VID_AT = 2048
const VID_MAGIC = [0x55, 0x42, 0x49, 0x21, 0x01]
const BL2_MTDS = [0, 2, 4, 6]
const TWINS = [
  { name: 'tee', first: 'tee1', second: 'tee2' },
  { name: 'scp', first: 'scp_a', second: 'scp_b' },
  { name: 'mcupm', first: 'mcupm_a', second: 'mcupm_b' },
] as const
const STAMPED = ['uboot_a', 'uboot_b', 'tee1', 'tee2']
const UNCHECKED = 'not checked, the volume table is not the one of this Echo'
const UNSOUND = 'cannot be read soundly from the backup'
const IDME_VOLUME = 'idme_nand'
const IDME_MAGIC = 'beefdeed'
const IDME_HEADER = 16
const IDME_RECORD = 28
const IDME_ADDRESSES = ['mac_addr', 'wifi_mac_addr', 'wifi_mac']
const COMPARED = new Set([...STAMPED, ...TWINS.flatMap(({ first, second }) => [first, second]), 'misc', IDME_VOLUME, ...plan.writable])

export interface VerifiedBackup {
  manifest: Manifest
  piece: (mtd: number, index: number) => Promise<Uint8Array>
}

export interface Check {
  id: string
  ok: boolean
  detail: string
}

export interface Identity {
  readonly checks: readonly Readonly<Check>[]
  readonly fingerprint: string | null
  readonly unclear: readonly string[]
}

export interface WayBack {
  volumes: Record<string, string>
  idmePeb: number
  recorded: boolean
}

export const known = ({ checks }: Identity): boolean => checks.length > 0 && checks.every((check) => check.ok)

const check = (id: string, ok: boolean, detail: string): Check => ({ id, ok, detail })

const rawPage = ({ limits }: Plan): number => limits.page + limits.oob

const rawPeb = (rules: Plan): number => (rules.limits.peb / rules.limits.page) * rawPage(rules)

const dataPages = (rules: Plan, raw: Uint8Array): Uint8Array[] => {
  const size = rawPage(rules)
  return Array.from({ length: Math.ceil(raw.length / size) }, (_, i) => raw.subarray(i * size, i * size + rules.limits.page))
}

const readPiece = async ({ manifest, piece }: VerifiedBackup, mtd: number, index: number): Promise<Uint8Array> => {
  let data: Uint8Array
  try {
    data = await piece(mtd, index)
  } catch (error) {
    if (error instanceof Stop) throw error
    throw new Stop('E_BACKUP', 'A piece of the backup could not be read.')
  }
  const part = manifest.parts.find((entry) => entry.mtd === mtd && entry.index === index)
  if (!part || sha(data) !== part.sha256) throw new Stop('E_BACKUP', 'A piece of the backup is not the one that was checked. Nothing is written.')
  return data
}

const eccOffsets = (rules: Plan, manifest: Manifest): number[] =>
  manifest.parts.filter((part) => part.mtd === rules.device.ubiMtd).flatMap((part) => part.ecc)

const ubiSource = (rules: Plan, backup: VerifiedBackup): RawSource => {
  const { manifest } = backup
  const mtd = manifest.mtds[rules.device.ubiMtd]
  if (!mtd) throw new Stop('E_BACKUP', 'The backup is not complete. Nothing is written without it.')
  const size = (rules.limits.nandChunk / rules.limits.peb) * rawPeb(rules)
  let cached: { index: number; data: Uint8Array } | null = null
  return {
    pebs: Math.floor(mtd.size / rules.limits.peb),
    read: async (offset, length) => {
      const index = Math.floor(offset / size)
      if (cached?.index !== index) cached = { index, data: await readPiece(backup, mtd.index, index) }
      const start = offset - index * size
      if (start + length > cached.data.length) throw new Stop('E_BACKUP', 'The backup is cut off.')
      return cached.data.subarray(start, start + length)
    },
  }
}

interface Block {
  peb: number
  sqnum: bigint
  whole: boolean
}

interface Flash {
  rules: Plan
  source: RawSource
  copies: Map<string, Block>
  doubled: Set<string>
  damaged: Set<number>
  unclear: string[]
}

const judged = new WeakMap<Identity, { given: VerifiedBackup; backup: VerifiedBackup; flash: Flash }>()

const readData = async (rules: Plan, source: RawSource, peb: number): Promise<Bytes> =>
  concat(...dataPages(rules, await source.read(peb * rawPeb(rules), rawPeb(rules))))

const scan = async (rules: Plan, source: RawSource, ecc: number[]): Promise<Flash> => {
  const dataAt = rules.limits.peb - rules.limits.leb
  const copies = new Map<string, Block>()
  const numbers = new Set<string>()
  const doubled = new Set<string>()
  const unclear = new Set<string>()
  for (let peb = 0; peb < source.pebs; peb++) {
    const data = await readData(rules, source, peb)
    const head = data.subarray(VID_AT, VID_AT + 64)
    const at = view(head)
    if (!VID_MAGIC.every((byte, i) => head[i] === byte) || crcRaw(head.subarray(0, 60)) !== at.getUint32(60)) {
      const start = peb * rules.limits.peb
      const unread = (from: number, to: number): boolean => ecc.some((offset) => offset >= start + from && offset < start + to)
      const name = await nameless(data, { headers: unread(0, dataAt), data: unread(dataAt, rules.limits.peb) }, async () => data.subarray(dataAt))
      if (name) unclear.add(name)
      continue
    }
    const size = at.getUint32(20)
    const whole = head[6] === 0 || (size <= data.length - dataAt && crcRaw(data.subarray(dataAt, dataAt + size)) === at.getUint32(32))
    const sqnum = at.getBigUint64(40)
    const key = `${at.getUint32(8)}/${at.getUint32(12)}`
    if (numbers.has(`${key}/${sqnum}`)) doubled.add(key)
    numbers.add(`${key}/${sqnum}`)
    const have = copies.get(key)
    if (!have || (whole === have.whole ? sqnum > have.sqnum : whole)) copies.set(key, { peb, sqnum, whole })
  }
  const damaged = new Set(ecc.map((offset) => Math.floor(offset / rules.limits.peb)))
  return { rules, source, copies, doubled, damaged, unclear: [...unclear] }
}

const readLeb = async ({ rules, source }: Flash, block: Block | undefined): Promise<Bytes> =>
  block ? (await readData(rules, source, block.peb)).subarray(rules.limits.peb - rules.limits.leb) : padded(rules.limits.leb)

const soundBlocks = ({ rules, copies, damaged }: Flash, name: string): (Block | undefined)[] | null => {
  const volume = rules.volumes.find((entry) => entry.name === name)
  if (!volume) return null
  const blocks = Array.from({ length: volume.lebs }, (_, lnum) => copies.get(`${volume.id}/${lnum}`))
  return blocks.every((block) => !block || (block.whole && !damaged.has(block.peb))) ? blocks : null
}

const content = async (flash: Flash, name: string): Promise<Bytes | null> => {
  const blocks = soundBlocks(flash, name)
  if (!blocks) return null
  const { leb } = flash.rules.limits
  const out = new Uint8Array(blocks.length * leb)
  for (const [lnum, block] of blocks.entries()) out.set(await readLeb(flash, block), lnum * leb)
  return out
}

const readTable = async (flash: Flash, lnum: number): Promise<Bytes | null> => {
  const block = flash.copies.get(`${TABLE_ID}/${lnum}`)
  if (!block) return null
  const data = await readLeb(flash, block)
  const table = data.slice(0, RECORDS * RECORD)
  const sound = rows(table).every((row) => crcRaw(row.subarray(0, RECORD - 4)) === view(row).getUint32(RECORD - 4))
  return sound ? table : null
}

const rows = (table: Uint8Array): Uint8Array[] =>
  Array.from({ length: RECORDS }, (_, id) => table.subarray(id * RECORD, (id + 1) * RECORD))

const tableFaults = (rules: Plan, table: Uint8Array): { layout: string[]; markers: string[] } => {
  const layout: string[] = []
  const markers: string[] = []
  rows(table).forEach((row, id) => {
    const volume = rules.volumes.find((entry) => entry.id === id)
    const at = view(row)
    if (!volume) {
      if (at.getUint32(0) !== 0) layout.push('it has volumes that do not belong there')
      return
    }
    const same =
      equal(row.subarray(16, 16 + at.getUint16(14)), utf8(volume.name)) && at.getUint32(0) === volume.lebs && at.getUint32(4) === 1 &&
      at.getUint32(8) === 0 && at.getUint8(12) === 1
    if (!same) layout.push(`volume ${volume.name} has another name, size or type`)
    else if (at.getUint8(13) !== 0) markers.push(`volume ${volume.name} has upd_marker ${at.getUint8(13)}`)
  })
  return { layout, markers }
}

const partitions = ({ limits, known: { partitions: wanted } }: Plan, { mtds }: Manifest): Check => {
  const same =
    mtds.length === wanted.length &&
    mtds.every(
      (mtd, index) =>
        mtd.index === index && mtd.name === wanted[index]?.name && mtd.size === wanted[index]?.bytes && mtd.erase === limits.peb &&
        mtd.write === limits.page && mtd.oob === limits.oob,
    )
  return check('partitions', same, same ? 'the eight known ones' : 'not the names and sizes of this Echo')
}

const dataDigest = async (rules: Plan, backup: VerifiedBackup, mtd: number): Promise<string> => {
  const hash = hasher()
  for (const part of backup.manifest.parts.filter((entry) => entry.mtd === mtd)) {
    for (const page of dataPages(rules, await readPiece(backup, part.mtd, part.index))) hash.update(page)
  }
  return hex(hash.digest())
}

const loaders = async (rules: Plan, backup: VerifiedBackup): Promise<Check[]> => {
  const copies: string[] = []
  for (const mtd of BL2_MTDS) copies.push(await dataDigest(rules, backup, mtd))
  const different = new Set(copies).size
  const first = copies[0] as string
  const build = first.startsWith(rules.known.bl2Prefix)
  return [
    check('bl2-copies', different === 1, `${different} different contents in four copies`),
    check('bl2-build', build, `${first}, ${build ? 'the known' : 'an unknown'} build`),
  ]
}

const volumeTable = async (flash: Flash): Promise<{ result: Check; usable: boolean }> => {
  const failed = (detail: string) => ({ result: check('volume-table', false, detail), usable: false })
  const first = await readTable(flash, 0)
  const second = await readTable(flash, 1)
  if (!first || !second) return failed('a copy is missing or a record has a wrong CRC')
  for (const table of [first, second]) {
    const { layout } = tableFaults(flash.rules, table)
    if (layout.length > 0) return failed(layout.join('; '))
  }
  if (!equal(first, second)) return failed('the two copies of the volume table differ')
  const { markers } = tableFaults(flash.rules, first)
  const detail = markers.length === 0 ? `${flash.rules.volumes.length} volumes, two equal copies, no upd_marker` : markers.join('; ')
  return { result: check('volume-table', markers.length === 0, detail), usable: true }
}

const compareTwins = async (flash: Flash, first: string, second: string): Promise<{ readable: boolean; same: boolean; digest: string | null }> => {
  const held = soundBlocks(flash, first)
  const twin = soundBlocks(flash, second)
  const hash = hasher()
  let same = held !== null && twin !== null && held.length === twin.length
  for (const [lnum, block] of (held ?? []).entries()) {
    const data = await readLeb(flash, block)
    hash.update(data)
    if (same) same = equal(data, await readLeb(flash, twin?.[lnum]))
  }
  return { readable: held !== null && twin !== null, same, digest: held ? hex(hash.digest()) : null }
}

const twins = async (rules: Plan, flash: Flash | null): Promise<Check[]> => {
  const out: Check[] = []
  for (const { name, first, second } of TWINS) {
    if (!flash) {
      out.push(check(`${name}-equal`, false, UNCHECKED), check(`${name}-version`, false, UNCHECKED))
      continue
    }
    const { readable, same, digest } = await compareTwins(flash, first, second)
    const word = !readable ? UNSOUND : same ? 'equal' : 'different'
    out.push(check(`${name}-equal`, same, `${first} and ${second}: ${word}`))
    const wanted = digest === rules.known.firmware[name]
    out.push(check(`${name}-version`, wanted, digest === null ? UNSOUND : `${digest}, ${wanted ? 'the known' : 'an unknown'} version`))
  }
  return out
}

const stamps = (data: Bytes | null): number[] => {
  if (!data) return []
  try {
    return antiRollback(data)
  } catch {
    return []
  }
}

const rollback = async (rules: Plan, flash: Flash | null): Promise<Check[]> => {
  const out: Check[] = []
  for (const name of STAMPED) {
    const id = `rollback-${name}`
    if (!flash) {
      out.push(check(id, false, UNCHECKED))
      continue
    }
    const versions = stamps(await content(flash, name))
    const good = versions.length > 0 && versions.every((version) => version === rules.antiRollbackVersion)
    const detail = versions.length === 0 ? 'anti-rollback-version not readable' : `anti-rollback-version ${versions.join(' ')}`
    out.push(check(id, good, detail))
  }
  return out
}

const firstLoader = async (flash: Flash | null): Promise<Check> => {
  if (!flash) return check('misc', false, UNCHECKED)
  const misc = await content(flash, 'misc')
  if (!misc) return check('misc', false, UNSOUND)
  const good = firstCopy(misc) === 'a'
  return check('misc', good, good ? 'BL2 starts loader a, marked successful' : 'BL2 is not set to start loader a, marked successful')
}

const textOf = (data: Uint8Array): Uint8Array => {
  const end = data.indexOf(0)
  return end < 0 ? data : data.subarray(0, end)
}

const idmeField = (data: Uint8Array, wanted: string): Uint8Array | null => {
  if (!equal(data.subarray(0, IDME_MAGIC.length), utf8(IDME_MAGIC))) return null
  let at = IDME_HEADER
  while (at + IDME_RECORD <= data.length) {
    const name = textOf(data.subarray(at, at + 16))
    const end = at + IDME_RECORD + view(data).getUint32(at + 16, true)
    if (end > data.length || name.length === 0) return null
    if (equal(name, utf8(wanted))) return textOf(data.subarray(at + IDME_RECORD, end))
    at = end
  }
  return null
}

const usableAddress = (value: Uint8Array | null): boolean => {
  const digits = value?.filter((byte) => byte !== 0x3a && byte !== 0x0a)
  if (digits?.length !== 12) return false
  const address = String.fromCharCode(...digits).toLowerCase()
  return /^[0-9a-f][02468ace][0-9a-f]{10}$/.test(address) && address !== '000000000000'
}

const unitIdentity = async (flash: Flash | null): Promise<{ result: Check; fingerprint: string | null }> => {
  const failed = (detail: string) => ({ result: check('identity', false, detail), fingerprint: null })
  if (!flash) return failed(UNCHECKED)
  const volume = flash.rules.volumes.find((entry) => entry.name === IDME_VOLUME)
  if (!volume) return failed(UNSOUND)
  if (Array.from({ length: volume.lebs }, (_, lnum) => lnum).some((lnum) => !flash.copies.has(`${volume.id}/${lnum}`))) {
    return failed('the identity volume is not mapped')
  }
  const data = await content(flash, IDME_VOLUME)
  if (!data) return failed(UNSOUND)
  if (!IDME_ADDRESSES.some((name) => usableAddress(idmeField(data, name)))) return failed('the identity volume holds no usable identity')
  return { result: check('identity', true, 'readable, with a usable factory address'), fingerprint: sha(data) }
}

export const identify = async (rules: Plan, given: VerifiedBackup): Promise<Identity> => {
  const backup = { manifest: structuredClone(given.manifest), piece: given.piece }
  const checks = [partitions(rules, backup.manifest), ...(await loaders(rules, backup))]
  const scanned = await scan(rules, ubiSource(rules, backup), eccOffsets(rules, backup.manifest))
  const table = await volumeTable(scanned)
  const flash = table.usable ? scanned : null
  checks.push(table.result, ...(await twins(rules, flash)))
  checks.push(...(await rollback(rules, flash)), await firstLoader(flash))
  const identity = await unitIdentity(flash)
  checks.push(identity.result)
  const result = Object.freeze({
    checks: Object.freeze(checks.map((entry) => Object.freeze(entry))), fingerprint: identity.fingerprint, unclear: Object.freeze(scanned.unclear),
  })
  if (known(result)) judged.set(result, { given, backup, flash: scanned })
  return result
}

const sameBlocks = ({ copies, doubled }: Flash, map: UbiMap): boolean =>
  [{ id: TABLE_ID, lebs: 2 }, ...plan.volumes.filter((volume) => COMPARED.has(volume.name))].every(({ id, lebs }) =>
    Array.from({ length: lebs }, (_, lnum) => lnum).every((lnum) => {
      const key = `${id}/${lnum}`
      return !doubled.has(key) && copies.get(key)?.peb === map.volumes.get(id)?.get(lnum)?.peb
    }),
  )

export const savedVolume = async (given: VerifiedBackup, name: string): Promise<{ data: Bytes; sha256: string }> => {
  const source = ubiSource(plan, given)
  const parts: Bytes[] = []
  const { sha256 } = await readVolume(source, await scanUbi(source, eccOffsets(plan, given.manifest)), name, async (data) => void parts.push(data.slice()))
  return { data: concat(...parts), sha256 }
}

export const wayBack = async (given: VerifiedBackup, identity: Identity): Promise<WayBack> => {
  const seen = judged.get(identity)
  if (seen?.given !== given) {
    throw new Stop('E_BASELINE', 'This backup was not recognised as the backup of a known Echo, so no way back is made from it and nothing is written.')
  }
  const { backup } = seen
  const source = ubiSource(plan, backup)
  try {
    const map = await scanUbi(source, eccOffsets(plan, backup.manifest))
    if (!sameBlocks(seen.flash, map)) {
      throw new Stop('E_BASELINE', 'The backup holds two versions of a part of the flash and it is not certain which one is valid. Nothing is written.')
    }
    const idmePeb = pebOf(map, IDME_VOLUME, 0) as number
    const volumes: Record<string, string> = {}
    const records = new Uint8Array(2 * plan.limits.leb)
    let filled = 0
    const keep = async (data: Uint8Array): Promise<void> => {
      const part = data.subarray(0, records.length - filled)
      records.set(part, filled)
      filled += part.length
    }
    for (const name of plan.writable) volumes[name] = (await readVolume(source, map, name, name === 'cache' ? keep : undefined)).sha256
    const recorded = [0, plan.limits.leb].some((at) => decodeRecord(records.subarray(at)) !== null)
    return { volumes, idmePeb, recorded }
  } catch (error) {
    if (error instanceof Stop) throw error
    throw new Stop('E_BASELINE', `This Echo cannot be brought back with this kit, so nothing is written: ${(error as Error).message}.`)
  }
}

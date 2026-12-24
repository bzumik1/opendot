import { concat, crc32, equal, hex, padded, sha, unhex, view, type Bytes } from './bytes'
import { LEB, plan, type RecordSpec, type Slot } from './plan'

const MAGIC = 0x5242444f

export interface SlotRecord {
  seq: number
  active: Slot
  flags: number
  maxFail: number
  buildA: string
  buildB: string
}

const NO_BUILD = '0000000000000000'

export const encodeRecord = (record: SlotRecord, commitTime = 0n): Bytes => {
  if (!Number.isInteger(record.seq) || record.seq < 1 || record.seq > 0xfffffffe) throw new Error('bad sequence')
  const out = new Uint8Array(64)
  const at = view(out)
  at.setUint32(0, MAGIC, true)
  at.setUint16(4, 1, true)
  at.setUint16(6, 64, true)
  at.setUint32(8, record.seq, true)
  at.setUint8(12, record.active === 'a' ? 0 : 1)
  at.setUint8(13, record.flags)
  at.setUint8(14, record.maxFail)
  at.setBigUint64(16, commitTime, true)
  const [a, b] = [unhex(record.buildA), unhex(record.buildB)]
  if (a.length !== 8 || b.length !== 8) throw new Error('bad build')
  out.set(a, 24)
  out.set(b, 32)
  at.setUint32(60, crc32(out.subarray(0, 60)), true)
  return out
}

export const decodeRecord = (data: Uint8Array): SlotRecord | null => {
  if (data.length < 64) return null
  const at = view(data)
  if (at.getUint32(0, true) !== MAGIC || at.getUint16(4, true) !== 1 || at.getUint16(6, true) !== 64) return null
  if (at.getUint32(60, true) !== crc32(data.subarray(0, 60))) return null
  const seq = at.getUint32(8, true)
  const active = at.getUint8(12)
  const flags = at.getUint8(13)
  const maxFail = at.getUint8(14)
  if (seq === 0 || seq === 0xffffffff || active > 1 || !((flags >> active) & 1)) return null
  if (maxFail < 1 || maxFail > 7) return null
  return {
    seq,
    active: active === 0 ? 'a' : 'b',
    flags,
    maxFail,
    buildA: hex(data.subarray(24, 32)),
    buildB: hex(data.subarray(32, 40)),
  }
}

export const recordImage = (record: SlotRecord): Bytes => {
  const leb = padded(LEB)
  leb.set(encodeRecord(record))
  return concat(leb, leb)
}

export const readRecord = (image: Uint8Array): SlotRecord | null => {
  const first = image.subarray(0, 64)
  const second = image.subarray(LEB, LEB + 64)
  return equal(first, second) ? decodeRecord(first) : null
}

export const squashfsLength = (head: Uint8Array): number => {
  if (head.length < 96 || hex(head.subarray(0, 4)) !== '68737173') throw new Error('not a SquashFS image')
  const used = view(head).getBigUint64(40, true)
  if (used < 96n || used > 0x40000000n) throw new Error('bad SquashFS length')
  return Math.ceil(Number(used) / 4096) * 4096
}

export const buildId = (system: Uint8Array): string => {
  const used = squashfsLength(system)
  if (used > system.length) throw new Error('the SquashFS image is cut off')
  if (system.subarray(used).some((byte) => byte !== 0xff)) throw new Error('data follows the SquashFS image')
  return sha(system.subarray(0, used)).slice(0, 16)
}

export const planRecord = (
  spec: RecordSpec,
  present: number,
  builds: { oldA: string; oldB: string; newA: string; newB: string },
): SlotRecord => ({
  seq: present + spec.offset,
  active: spec.active,
  flags: 4 | (spec.a ? 1 : 0) | (spec.b ? 2 : 0),
  maxFail: 3,
  buildA: spec.a === 'old' ? builds.oldA : spec.a === 'new' ? builds.newA : NO_BUILD,
  buildB: spec.b === 'old' ? builds.oldB : spec.b === 'new' ? builds.newB : NO_BUILD,
})

export const recordNames = Object.keys(plan.records)

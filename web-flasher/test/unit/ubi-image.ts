import { crcRaw, padded, view } from '../../src/core/bytes'
import { LEB, plan } from '../../src/core/plan'
import { RAW_PEB, type RawSource } from '../../src/core/ubi'

const { peb: PEB, page: PAGE, oob: OOB } = plan.limits
const RAW_PAGE = PAGE + OOB
const RECORD = 172
export const LAYOUT = 0x7fffefff

export interface Block {
  volume: number
  lnum: number
  sqnum: bigint
  data: Uint8Array
  copy?: boolean
  badDataCrc?: boolean
  badHeader?: boolean
}

export interface Image {
  pebs: Uint8Array[]
  raw: () => Uint8Array
}

const put32 = (target: Uint8Array, at: number, value: number): void => view(target).setUint32(at, value >>> 0)

export const volumeTable = (overrides: { id: number; patch: (record: Uint8Array) => void }[] = []): Uint8Array => {
  const table = new Uint8Array(128 * RECORD)
  for (let id = 0; id < 128; id++) {
    const record = table.subarray(id * RECORD, (id + 1) * RECORD)
    const entry = plan.volumes.find((volume) => volume.id === id)
    if (entry) {
      put32(record, 0, entry.lebs)
      put32(record, 4, 1)
      put32(record, 8, 0)
      record[12] = 1
      record[13] = 0
      view(record).setUint16(14, entry.name.length)
      record.set(new TextEncoder().encode(entry.name), 16)
    }
    overrides.find((override) => override.id === id)?.patch(record)
    put32(record, RECORD - 4, crcRaw(record.subarray(0, RECORD - 4)))
  }
  return table
}

export const peb = (seq: number, block: Block | null, options: { badEc?: boolean; vidAt?: number } = {}): Uint8Array => {
  const vidAt = options.vidAt ?? 64
  const out = padded(PEB)
  const ec = out.subarray(0, 64)
  ec.fill(0)
  ec.set([0x55, 0x42, 0x49, 0x23, 1])
  put32(ec, 16, vidAt)
  put32(ec, 20, PEB - LEB)
  put32(ec, 24, seq)
  put32(ec, 60, crcRaw(ec.subarray(0, 60)) ^ (options.badEc ? 1 : 0))
  if (block) {
    const vid = out.subarray(vidAt, vidAt + 64)
    vid.fill(0)
    vid.set([0x55, 0x42, 0x49, 0x21, 1])
    vid[5] = 1
    vid[6] = block.copy ? 1 : 0
    put32(vid, 8, block.volume)
    put32(vid, 12, block.lnum)
    put32(vid, 20, block.data.length)
    put32(vid, 32, crcRaw(block.data) ^ (block.badDataCrc ? 1 : 0))
    view(vid).setBigUint64(40, block.sqnum)
    put32(vid, 60, crcRaw(vid.subarray(0, 60)) ^ (block.badHeader ? 1 : 0))
    out.set(block.data, PEB - LEB)
  }
  return out
}

export const toRaw = (pebs: Uint8Array[]): Uint8Array => {
  const raw = new Uint8Array(pebs.length * RAW_PEB).fill(0xff)
  pebs.forEach((data, index) => {
    for (let page = 0; page < PEB / PAGE; page++) {
      raw.set(data.subarray(page * PAGE, (page + 1) * PAGE), index * RAW_PEB + page * RAW_PAGE)
    }
  })
  return raw
}

export const source = (raw: Uint8Array): RawSource => ({
  pebs: Math.floor(raw.length / RAW_PEB),
  read: async (offset, length) => raw.slice(offset, offset + length),
})

export const padLeb = (data: Uint8Array): Uint8Array => {
  const out = padded(LEB)
  out.set(data)
  return out
}

export const layoutPebs = (seq: number, table = volumeTable()): Uint8Array[] => [
  peb(seq, { volume: LAYOUT, lnum: 0, sqnum: 1n, data: table }),
  peb(seq, { volume: LAYOUT, lnum: 1, sqnum: 2n, data: table }),
]

export const dumpOf = (seq: number, blocks: Block[], extra: Uint8Array[] = []): Uint8Array => toRaw([...layoutPebs(seq), ...blocks.map((block) => peb(seq, block)), ...extra])
export const idOf = (name: string): number => plan.volumes.find((volume) => volume.name === name)?.id as number

import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

export interface Vectors {
  slotRecord: { name: string; seq: number; active: 'a' | 'b'; flags: number; maxFail: number; commitTime: string; buildA: string; buildB: string; hex: string }[]
  buildIds: { used: number; total: number; mul: number; add: number; buildId: string; sha256: string }[]
  records: { seq: number; active: 'a' | 'b'; bootable: string; flags: number; buildA: string; buildB: string; record: string; imageSha256: string }[]
  fdt: { name: string; hex: string; properties: { path: string; name: string; valueHex: string }[]; antiRollback: number[] }[]
  od1: { args: string; sum: string }[]
  wifi: { ssid: string; password: string; packet: string }[]
  reports: { nonce: string; line: string; slot: string; reason: string; trial: number; seq: number; fit: string; uboot: string | null; boot: string; up: number; mac: string }[]
  ubiCrc: { hex: string; crc: string }[]
}

export const vectors = JSON.parse(readFileSync(fileURLToPath(new URL('../../shared/vectors.json', import.meta.url)), 'utf8')) as Vectors

export const squashfs = (used: number, total: number, mul: number, add: number): Uint8Array<ArrayBuffer> => {
  const out = new Uint8Array(total).fill(0xff)
  for (let i = 0; i < used; i++) out[i] = (i * mul + add) & 255
  out.set([0x68, 0x73, 0x71, 0x73], 0)
  new DataView(out.buffer).setBigUint64(40, BigInt(used), true)
  return out
}

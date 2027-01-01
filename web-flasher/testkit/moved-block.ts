import type { Bytes } from '../src/core/bytes'
import type { plan } from '../src/core/plan'
import type { SoftEcho } from './vault'

export const erased = (block: Uint8Array): void => void block.fill(0xff)

export const moving = (soft: SoftEcho, rules: typeof plan, change: (block: Uint8Array) => void = () => {}, old = erased, by = -1): void => {
  const { peb, page, oob } = rules.limits
  const raw = (peb / page) * (page + oob)
  let moved: { from: number; to: number; block: Bytes } | null = null
  soft.reading = (command, data, ecc) => {
    const [, mtd, offset, length] = command.words.map(Number) as [number, number, number, number]
    if (mtd !== rules.device.ubiMtd) return { data, ecc }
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

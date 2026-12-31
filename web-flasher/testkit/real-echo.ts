import { expectedParts, partPath } from '../src/core/backup'
import { concat, crcRaw, padded, sha, utf8, view, type Bytes } from '../src/core/bytes'
import type { Manifest } from '../src/core/journal'
import { LEB, plan, type Plan } from '../src/core/plan'
import { RAW_PEB } from '../src/core/ubi'
import { be, uboot } from '../test/unit/fit'
import { idOf, LAYOUT, peb, toRaw, volumeTable } from '../test/unit/ubi-image'
import { noise, wideRules, type Backup } from './archive'
import { BOOT } from './vault'

export interface RealEcho {
  backup: Backup
  rules: Plan
}

const { limits, device: { ubiMtd }, known } = wideRules
const PER_PIECE = limits.nandChunk / limits.peb

const ALONE = new Set(['uboot_a', 'uboot_b', 'tee1', 'tee2', 'idme_nand', 'misc'])
const TWIN: Record<string, string> = { tee2: 'tee1', scp_b: 'scp_a', mcupm_b: 'mcupm_a', uboot_b: 'uboot_a' }

const fixed = (value: string): Bytes => {
  const out = new Uint8Array(16)
  out.set(utf8(value))
  return out
}

const identity = (address: string): Bytes => {
  const length = new Uint8Array(4)
  view(length).setUint32(0, address.length, true)
  return concat(fixed('beefdeed2.1'), fixed('mac_addr'), length, new Uint8Array(8), utf8(address))
}

const misc = (): Bytes => concat(new Uint8Array(0x360), Uint8Array.from([0, 0x41, 0x42, 0x42, 1, 0x8f, 0x8e, 0]))

interface Place {
  volume: string
  lnum: number
}

export const realEcho = (seed = 9000): RealEcho => {
  const fit = uboot(be(2))
  const places: Place[] = [
    { volume: 'layout', lnum: 0 },
    { volume: 'layout', lnum: 1 },
    ...plan.volumes.flatMap(({ name, lebs }) => Array.from({ length: ALONE.has(name) ? 1 : lebs }, (_, lnum) => ({ volume: name, lnum }))),
  ]

  const contents = (volume: string, lnum: number): Uint8Array => {
    const name = TWIN[volume] ?? volume
    if (name === 'layout') return volumeTable()
    if (name === 'uboot_a' || name === 'tee1') return fit
    if (name === 'idme_nand') return identity('020000000001')
    if (name === 'misc') return misc()
    return noise(LEB, seed + idOf(name) * 1000 + lnum)
  }

  const block = (number: number): Uint8Array => {
    const place = places[number]
    const out = peb(7, place
      ? { volume: place.volume === 'layout' ? LAYOUT : idOf(place.volume), lnum: place.lnum, sqnum: BigInt(number + 1), data: contents(place.volume, place.lnum) }
      : null)
    if (place) {
      out.copyWithin(2048, 64, 128)
      out.fill(0xff, 64, 128)
    }
    view(out).setUint32(16, 2048)
    view(out).setUint32(60, crcRaw(out.subarray(0, 60)))
    return out
  }

  const loader = noise(limits.peb, seed + 1)
  const raw = (mtd: number, index: number, length: number): Bytes => {
    if (mtd === ubiMtd) {
      return new Uint8Array(toRaw(Array.from({ length: length / limits.peb }, (_, i) => block(index * PER_PIECE + i))))
    }
    const data = mtd % 2 === 0 ? loader : noise(length, seed + 10 + mtd)
    const out = new Uint8Array((length / limits.peb) * RAW_PEB).fill(0xff)
    for (let at = 0, to = 0; at < length; at += limits.page, to += limits.page + limits.oob) out.set(data.subarray(at, at + limits.page), to)
    return out
  }

  const mtds: Manifest['mtds'] = known.partitions.map(({ name, bytes }, index) => ({
    index, size: bytes, erase: limits.peb, write: limits.page, oob: limits.oob, name,
  }))
  const wanted = expectedParts(mtds, wideRules)
  const parts = wanted.map((want) => ({ ...want, bytes: (want.length / limits.peb) * RAW_PEB, sha256: '', ecc: [] as number[], boot: BOOT }))
  const byPath = new Map(wanted.map((want) => [partPath(want), want]))

  let last: { path: string; data: Bytes } | null = null
  const pieces = {
    get: (path: string): Bytes | undefined => {
      const want = byPath.get(path)
      if (!want) return undefined
      if (last?.path !== path) last = { path, data: raw(want.mtd, want.index, want.length) }
      return last.data
    },
  } as unknown as Map<string, Bytes>

  const volumeSha = (name: string): string => {
    const lebs = plan.volumes.find((volume) => volume.name === name)?.lebs as number
    return sha(concat(...Array.from({ length: lebs }, (_, lnum) => {
      const data = padded(LEB)
      if (!ALONE.has(name) || lnum === 0) data.set(contents(name, lnum))
      return data
    })))
  }

  return {
    backup: { manifest: { version: 1, mtds, parts, complete: true }, pieces },
    rules: {
      ...wideRules,
      known: {
        partitions: known.partitions,
        bl2Prefix: sha(loader).slice(0, 16),
        firmware: { tee: volumeSha('tee1'), scp: volumeSha('scp_a'), mcupm: volumeSha('mcupm_a') },
      },
    },
  }
}

import { expectedParts, partPath } from '../src/core/backup'
import { concat, crcRaw, padded, sha, utf8, view, type Bytes } from '../src/core/bytes'
import type { Manifest } from '../src/core/journal'
import { LEB, plan, type Plan } from '../src/core/plan'
import { RAW_PEB } from '../src/core/ubi'
import { be, uboot } from '../test/unit/fit'
import { idOf, LAYOUT, peb, toRaw, volumeTable } from '../test/unit/ubi-image'
import { rules, wideRules, type Backup } from './archive'
import { BOOT, softEcho } from './vault'

export interface KnownEcho extends Backup {
  rules: Plan
  wire: Backup
  volumes: Record<string, string>
  fingerprint: string
}

export interface Options {
  address?: string
  system?: number
  second?: boolean
}

interface Copy {
  volume: string
  lnum: number
  data: Uint8Array
  sqnum: bigint
  torn?: boolean
}

const { peb: PEB, page, oob, nandChunk } = wideRules.limits
const { ubiMtd } = plan.device

const filled = (value: number): Uint8Array => new Uint8Array(1000).fill(value)

const fixed = (value: string): Bytes => {
  const out = new Uint8Array(16)
  out.set(utf8(value))
  return out
}

const identityOf = (address: string): Bytes => {
  const length = new Uint8Array(4)
  view(length).setUint32(0, address.length, true)
  return concat(fixed('beefdeed2.1'), fixed('mac_addr'), length, new Uint8Array(8), utf8(address))
}

const misc = (): Bytes => concat(new Uint8Array(0x360), Uint8Array.from([0, 0x41, 0x42, 0x42, 1, 0x8f, 0x8e, 0]))

const content = (address: string, system: number): [string, number, Uint8Array][] => {
  const fit = uboot(be(2))
  return [
    ['uboot_a', 0, fit], ['uboot_b', 0, fit], ['tee1', 0, fit], ['tee2', 0, fit], ['scp_a', 0, filled(0x51)], ['scp_b', 0, filled(0x51)],
    ['mcupm_a', 0, filled(0x52)], ['mcupm_b', 0, filled(0x52)], ['misc', 0, misc()], ['idme_nand', 0, identityOf(address)],
    ['boot_a', 0, filled(0x61)], ['boot_b', 0, filled(0x62)], ['system_a', 0, filled(system)], ['system_b', 1, filled(0x64)], ['cache', 2, filled(0x65)],
  ]
}

const flashBlock = ({ volume, lnum, data, sqnum, torn }: Copy): Uint8Array => {
  const out = peb(7, { volume: volume === 'layout' ? LAYOUT : idOf(volume), lnum, sqnum, data })
  out.copyWithin(2048, 64, 128)
  out.fill(0xff, 64, 128)
  view(out).setUint32(16, 2048)
  view(out).setUint32(60, crcRaw(out.subarray(0, 60)) ^ (torn ? 1 : 0))
  return out
}

const volumeSha = (copies: Copy[], name: string): string => {
  const lebs = plan.volumes.find((volume) => volume.name === name)?.lebs as number
  return sha(concat(...Array.from({ length: lebs }, (_, lnum) => {
    const data = padded(LEB)
    const held = copies.find((copy) => copy.volume === name && copy.lnum === lnum)
    if (held) data.set(held.data)
    return data
  })))
}

export const knownEcho = ({ address = '020000000001', system = 0x63, second = false }: Options = {}): KnownEcho => {
  const copies: Copy[] = [
    { volume: 'layout', lnum: 0, data: volumeTable(), sqnum: 1n },
    { volume: 'layout', lnum: 1, data: volumeTable(), sqnum: 2n },
    ...content(address, system).map(([volume, lnum, data], i) => ({ volume, lnum, data, sqnum: BigInt(100 + i) })),
  ]
  const blocks = second
    ? [...copies, { ...(copies.find((copy) => copy.volume === 'boot_a') as Copy), sqnum: 1000n, torn: true }]
    : copies
  const raw = toRaw(blocks.map(flashBlock))
  const mtds: Manifest['mtds'] = plan.known.partitions.map(({ name }, index) => ({
    index, size: index === ubiMtd ? blocks.length * PEB : PEB, erase: PEB, write: page, oob, name,
  }))
  const loader = new Uint8Array(RAW_PEB).fill(0x42)
  const step = (nandChunk / PEB) * RAW_PEB
  const pieces = new Map<string, Bytes>()
  const parts = expectedParts(mtds, wideRules).map((want) => {
    const data = want.mtd === ubiMtd ? new Uint8Array(raw.subarray(want.index * step, (want.index + 1) * step)) : loader.slice()
    pieces.set(partPath(want), data)
    return { ...want, bytes: data.length, sha256: sha(data), ecc: [], boot: BOOT }
  })
  const asked = parts.map((part) => ({ ...part, index: part.offset / rules.limits.nandChunk }))
  return {
    manifest: { version: 1, mtds, parts, complete: true },
    pieces,
    wire: {
      manifest: { version: 1, mtds, parts: asked, complete: true },
      pieces: new Map(parts.map((part, i) => [partPath(asked[i] as (typeof asked)[number]), pieces.get(partPath(part)) as Bytes])),
    },
    rules: {
      ...wideRules,
      known: {
        partitions: mtds.map(({ name, size }) => ({ name, bytes: size })),
        bl2Prefix: sha(new Uint8Array(PEB).fill(0x42)).slice(0, 16),
        firmware: { tee: volumeSha(copies, 'tee1'), scp: volumeSha(copies, 'scp_a'), mcupm: volumeSha(copies, 'mcupm_a') },
      },
    },
    volumes: Object.fromEntries(plan.writable.map((name) => [name, volumeSha(copies, name)])),
    fingerprint: volumeSha(copies, 'idme_nand'),
  }
}

export const knownSoft = (echo: KnownEcho) => {
  const soft = softEcho(echo.wire)
  const state = { boot: BOOT, code: 0 }
  soft.answer = (command, lines) => {
    if (command.name === 'hello') return [`OK boot=${state.boot} mem=100000 flash=x attached=0 rolling=none job=none`]
    if (command.name === 'flash') return ['OK']
    if (command.name === 'poll') return [`OK done ${state.code} 0`]
    if (command.name === 'log') return [`OK 0 ${sha(new Uint8Array(0))}`]
    return lines
  }
  return { soft, state }
}

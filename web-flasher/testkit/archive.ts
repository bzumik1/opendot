import type { AccessFiles } from '../src/core/access'
import { archiveTail, checkArchive, frame, layout, manifestBytes, type Expected, type Signed } from '../src/core/archive'
import { expectedParts, partPath } from '../src/core/backup'
import { concat, sha, unhex, utf8, type Bytes } from '../src/core/bytes'
import type { Manifest } from '../src/core/journal'
import { apiKeyFile, sshPrivate, sshPublic } from '../src/core/keys'
import { plan } from '../src/core/plan'
import { openRelease, ROLES, type Release } from '../src/core/release'
import { bytesSource } from '../src/core/store'
import { release as bundle, TEST_KEY } from './web-release'

export const rules = { ...plan, releaseKeys: [TEST_KEY], limits: { ...plan.limits, nandChunk: 2 * plan.limits.peb } }
export const wideRules = { ...plan, releaseKeys: [TEST_KEY] }

const { peb, page, oob } = plan.limits
const { ubiMtd, mtdCount } = plan.device

export const noise = (length: number, seed: number): Bytes => {
  const words = new Uint32Array(Math.ceil(length / 4))
  let n = seed >>> 0
  for (let i = 0; i < words.length; i++) {
    n = (Math.imul(n, 1664525) + 1013904223) >>> 0
    words[i] = n
  }
  return new Uint8Array(words.buffer, 0, length)
}

export const table = (ubiPebs = 3): Manifest['mtds'] =>
  Array.from({ length: mtdCount }, (_, index) => ({
    index,
    size: (index === ubiMtd ? ubiPebs : 1) * peb,
    erase: peb,
    write: page,
    oob,
    name: index === ubiMtd ? 'ubi0' : `part${index}`,
  }))

export const unitFiles = (seed = 1): AccessFiles => {
  const login = new Uint8Array(32).fill(seed)
  const host = new Uint8Array(32).fill(seed + 1)
  const two = seed.toString(16).padStart(2, '0')
  return {
    login: utf8(sshPrivate(login, (length) => noise(length, seed))),
    'host.pub': utf8(sshPublic(host)),
    'access/wpa_supplicant.conf': utf8(`ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\nssid=${two.repeat(4)}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=${two.repeat(32)}\n}\n`),
    'access/authorized_keys': utf8(sshPublic(login)),
    'access/dropbear_ed25519_host_key': concat(unhex('0000000b7373682d6564323535313900000040'), host, host),
    'access/wlan-mac': utf8(`02:00:00:00:00:${two}\n`),
    'stage/api.key': apiKeyFile(`02:00:00:00:00:${two.toUpperCase()}`, `${'A'.repeat(42)}${'BCDEFGHIJK'[seed % 10]}=`),
  }
}

export interface Signature {
  signed: Signed
  release: Release
  files: Map<string, Bytes>
}

export interface Shaping {
  sizes?: Record<string, number>
  listed?: (files: { role: string; bytes: number; sha256: string }[]) => void
}

export const signedRelease = (name = '0.0-test', seed = 100, key?: Uint8Array, chosen = rules, { sizes, listed }: Shaping = {}): Signature => {
  const files = new Map<string, Bytes>()
  const made = bundle({
    ...(key ? { seed: key } : {}),
    document: (document) => {
      document.name = name
      for (const item of document.files as { role: string; bytes: number; sha256: string }[]) {
        const length = sizes?.[item.role] ?? (item.role.startsWith('uboot_') ? item.bytes : 700 + ROLES.indexOf(item.role) * 97)
        const data = noise(length, seed + ROLES.indexOf(item.role))
        files.set(item.role, data)
        item.bytes = data.length
        item.sha256 = sha(data)
      }
      const sum = (role: string): string => sha(files.get(role) as Bytes)
      document.checked = { uboot_a: sum('uboot_a'), uboot_b: sum('uboot_b'), system: sum('system-cannoli-base.sqfs') }
      listed?.(document.files as { role: string; bytes: number; sha256: string }[])
    },
  })
  const signed = { json: utf8(made.json), signature: utf8(made.signature) }
  return { signed, release: openRelease(chosen, signed.json, signed.signature), files }
}

export interface Backup {
  manifest: Manifest
  pieces: Map<string, Bytes>
}

export const backupOf = (mtds = table(), seed = 5000, chosen = rules): Backup => {
  const pieces = new Map<string, Bytes>()
  const parts = expectedParts(mtds, chosen).map((want, i) => {
    const data = noise(want.length + (want.length / page) * oob, seed + i)
    pieces.set(partPath(want), data)
    const ecc = want.mtd === ubiMtd ? [want.offset + page, want.offset + want.length - page] : []
    return { ...want, bytes: data.length, sha256: sha(data), ecc, boot: '00000000-0000-4000-8000-000000000000' }
  })
  return { manifest: { version: 1, mtds, parts, complete: true }, pieces }
}

export interface Made {
  file: Bytes
  expected: Expected
  tail: number
}

export const writeArchive = (backup = backupOf(), signature = signedRelease(), unit = unitFiles(), chosen = rules): Made => {
  const { manifest, pieces } = backup
  const { signed, release, files } = signature
  const fixed = layout(chosen, manifest.mtds, release, signed.json.length, signed.signature.length)
  const tail = archiveTail(chosen, manifest, signed, unit)
  const file = new Uint8Array(fixed.tail + tail.length)
  for (const entry of fixed.entries) {
    const data = entry.name === 'release.json'
      ? signed.json
      : entry.name === 'release.sig'
        ? signed.signature
        : (pieces.get(entry.name) ?? files.get(entry.name.slice('release/'.length))) as Bytes
    const around = frame(entry.name, entry.size)
    file.set(around.header, entry.header)
    file.set(data, entry.data)
    file.set(around.padding, entry.data + data.length)
  }
  file.set(tail, fixed.tail)
  return { file, expected: { manifest, signed, unit }, tail: fixed.tail }
}

export interface Member {
  name: string
  data: Bytes
}

export const members = (file: Bytes): Member[] => {
  const out: Member[] = []
  for (let at = 0; file[at] !== 0; ) {
    const name = new TextDecoder().decode(file.subarray(at, at + 100)).split('\0')[0] as string
    const size = parseInt(new TextDecoder().decode(file.subarray(at + 124, at + 135)), 8)
    out.push({ name, data: file.slice(at + 512, at + 512 + size) })
    at += 512 + Math.ceil(size / 512) * 512
  }
  return out
}

export const pack = (list: Member[]): Bytes =>
  concat(
    ...list.flatMap(({ name, data }) => {
      const around = frame(name, data.length)
      return [around.header, data, around.padding]
    }),
    new Uint8Array(1024),
  )

export const sealed = (list: Member[]): Bytes => {
  const sums = list
    .filter((member) => member.name !== 'SHA256SUMS')
    .map((member) => `${sha(member.data)}  ${member.name}\n`)
    .join('')
  return pack(list.map((member) => (member.name === 'SHA256SUMS' ? { ...member, data: utf8(sums) } : member)))
}

export const check = (file: Bytes, expected: Expected | null = null) => checkArchive(rules, bytesSource(file), expected)

export { manifestBytes }

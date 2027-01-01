import { ed25519 } from '@noble/curves/ed25519.js'
import { base64, concat, hex, sha, utf8, type Bytes } from '../src/core/bytes'
import type { Bundled } from '../src/core/release'
import plan from '../shared/plan.json' with { type: 'json' }

export const fit = (versions: number[]): Bytes => {
  const word = (value: number): Uint8Array => {
    const out = new Uint8Array(4)
    new DataView(out.buffer).setUint32(0, value)
    return out
  }
  const name = utf8('anti-rollback-version\0')
  const structure = concat(word(1), word(0), ...versions.flatMap((version) => [word(3), word(4), word(0), word(version)]), word(2), word(9))
  const strings = 40 + structure.length
  const header = [0xd00dfeed, strings + name.length, 40, strings, 0, 17, 16, 0, name.length, structure.length].map(word)
  return concat(...header, structure, name)
}

export const ramImage = (): Bytes => {
  const data = new Uint8Array(3 * 8192 + 1)
  data.set(fit([2, 2]))
  let n = 0
  for (let at = 128; at < data.length; at++) {
    n = (Math.imul(n, 1103515245) + 12345) >>> 0
    data[at] = (n >>> 16) & 0xff
  }
  return data
}

export const PACKAGE_FILES = ['ORIGIN', 'cannoli-612-Image', 'cannoli-612.itb', 'mt8519-amazon-cannoli-ro.dtb', 'system-cannoli-base.manifest', 'system-cannoli-base.sqfs']

const capacity = (name: string): number => plan.volumes.find((volume) => volume.name === name)!.lebs * plan.limits.leb

const SEED = new Uint8Array(32).fill(7)

export const TEST_KEY = hex(ed25519.getPublicKey(SEED))

export interface Change {
  image?: Bytes
  document?: (document: Record<string, unknown>) => void
  seed?: Uint8Array
}

export const release = (change: Change = {}): Bundled => {
  const image = change.image ?? ramImage()
  const roles = ['ram-uboot', 'flasher', 'uboot_a', 'uboot_b', 'sums', 'approved', 'reboot-arg', ...PACKAGE_FILES]
  const files = roles.map((role) => ({
    role,
    name: `test-${role}`,
    bytes: role === 'ram-uboot' ? image.length : role === 'uboot_a' || role === 'uboot_b' ? capacity(role) : 1,
    sha256: role === 'ram-uboot' ? sha(image) : sha(utf8(role)),
  }))
  const sum = (role: string): string => files.find((file) => file.role === role)!.sha256
  const document: Record<string, unknown> = {
    version: 1,
    product: 'cannoli',
    name: '0.0-test',
    serial: 1,
    files,
    approver: TEST_KEY,
    checked: { uboot_a: sum('uboot_a'), uboot_b: sum('uboot_b'), system: sum('system-cannoli-base.sqfs') },
  }
  change.document?.(document)
  const json = JSON.stringify(document)
  const signature = `${hex(ed25519.sign(concat(utf8('opendot release 1\0'), utf8(json)), change.seed ?? SEED))}\n`
  return { json, signature, ramUboot: base64(image) }
}

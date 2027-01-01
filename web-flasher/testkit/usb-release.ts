import { ed25519 } from '@noble/curves/ed25519.js'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { hex, sha, utf8, type Bytes } from '../src/core/bytes'
import type { Plan } from '../src/core/plan'
import type { Bundled } from '../src/core/release'
import { approvedList, seed } from './device'
import { factory } from './setup'
import { PACKAGE_FILES, ramImage, release, TEST_KEY } from './web-release'

export interface TestRelease extends Bundled {
  files: Map<string, Bytes>
  plan: Plan
}

const VERSION = '0.9.1-a'
const FIT = 'cannoli-612.itb'
const SYSTEM = 'system-cannoli-base.sqfs'
const APPROVER = seed(5)

export const testRelease = (echoBase = factory): TestRelease => {
  const read = (name: string): Bytes => new Uint8Array(readFileSync(join(echoBase, name)))
  const image = ramImage()
  const inPackage = new Map(PACKAGE_FILES.map((name) => [name, read(`package/${VERSION}/${name}`)]))
  const packed = (name: string): Bytes => inPackage.get(name) as Bytes
  const roles = new Map<string, Bytes>([
    ...inPackage,
    ['ram-uboot', image],
    ['flasher', read('flasher.itb')],
    ['uboot_a', read('uboot_a.fit')],
    ['uboot_b', read('uboot_b.fit')],
    ['sums', utf8(PACKAGE_FILES.map((name) => `${sha(packed(name))}  ${VERSION}/${name}\n`).join(''))],
    ['approved', approvedList(1, [{ version: VERSION, fit: packed(FIT), system: packed(SYSTEM) }], APPROVER)],
    ['reboot-arg', read('helper')],
  ])
  const nameOf = (role: string): string => (inPackage.has(role) ? role : `file-${role}`)
  const sum = (role: string): string => sha(roles.get(role) as Bytes)
  const bundled = release({
    image,
    document: (document) => {
      document.files = [...roles].map(([role, data]) => ({ role, name: nameOf(role), bytes: data.length, sha256: sum(role) }))
      document.approver = hex(ed25519.getPublicKey(APPROVER))
      document.checked = { uboot_a: sum('uboot_a'), uboot_b: sum('uboot_b'), system: sum(SYSTEM) }
    },
  })
  const plan = JSON.parse(readFileSync(join(echoBase, 'plan.json'), 'utf8')) as Plan
  return {
    ...bundled,
    files: new Map([...roles].map(([role, data]) => [nameOf(role), data])),
    plan: { ...plan, releaseKeys: [TEST_KEY] },
  }
}

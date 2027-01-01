import { RamImage } from '../src/core/bl2usb'
import { sha, utf8, type Bytes } from '../src/core/bytes'
import { SYSTEM } from '../src/core/package'
import type { Plan } from '../src/core/plan'
import { openRelease } from '../src/core/release'
import { bytesSource } from '../src/core/store'
import type { Stamp } from '../src/core/uboot'
import type { ReleaseFiles } from '../src/core/web/parts'
import { ramImage, release } from './web-release'

export interface ReleaseKit {
  files: Map<string, Bytes>
  stamps: { a: Stamp; b: Stamp }
}

export const releaseFiles = (rules: Plan, { files, stamps }: ReleaseKit): ReleaseFiles => {
  const image = ramImage()
  files.set('ram-uboot', image)
  const get = (role: string): Bytes => files.get(role) as Bytes
  const made = release({
    image,
    document: (document) => {
      for (const item of document.files as { role: string; bytes: number; sha256: string }[]) {
        item.bytes = get(item.role).length
        item.sha256 = sha(get(item.role))
      }
      document.checked = { uboot_a: sha(get('uboot_a')), uboot_b: sha(get('uboot_b')), system: sha(get(SYSTEM)) }
    },
  })
  const signed = { json: utf8(made.json), signature: utf8(made.signature) }
  return {
    release: openRelease(rules, signed.json, signed.signature),
    signed,
    image: RamImage.of(image, sha(image)),
    stamps,
    open: async (role) => bytesSource(get(role)),
    load: async (role) => get(role).slice(),
  }
}

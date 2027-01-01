import { hasher, hex, text, utf8, type Bytes } from '../bytes'
import { checkApproved, checkVersion, openApproved, PACKAGE_FILES, parseSums, SYSTEM, type Build } from '../package'
import { capacity, type Plan } from '../plan'
import { buildId } from '../record'
import { offer, openRelease, type Bundled, type Item, type Release } from '../release'
import { bytesSource, load, type Source, type Store } from '../store'
import { Stop } from '../stop'
import { inspectNewPair } from '../uboot'
import type { LoadRelease, ReleaseFiles } from './parts'

export type Download = (name: string) => Promise<ReadableStream<Uint8Array>>

const refuse = (message: string): never => {
  throw new Stop('E_RELEASE', message)
}

const refusing = async <T>(work: () => T | Promise<T>): Promise<T> => {
  try {
    return await work()
  } catch (error) {
    return refuse(error instanceof Stop ? error.message : 'The release could not be checked.')
  }
}

const received = async (download: Download, item: Item, progress: (done: number) => void): Promise<Blob> => {
  const broken = 'The release could not be downloaded. Check the internet connection and try again.'
  const reader = (await download(item.name).catch(() => refuse(broken))).getReader()
  const parts: Bytes[] = []
  const hash = hasher()
  let bytes = 0
  try {
    for (;;) {
      const { value, done } = await reader.read().catch(() => refuse(broken))
      if (done) break
      bytes += value.length
      if (bytes > item.bytes) refuse(`The downloaded file ${item.name} is longer than the release says.`)
      hash.update(value)
      parts.push(new Uint8Array(value))
      progress(bytes)
    }
  } finally {
    void reader.cancel().catch(() => {})
  }
  if (bytes !== item.bytes || hex(hash.digest()) !== item.sha256) refuse(`The downloaded file ${item.name} is not the one of the release.`)
  return new Blob(parts)
}

const stored = (files: Map<string, Source>): Store => ({
  label: 'release',
  open: async (path) => files.get(path.split('/').at(-1) as string) ?? null,
  create: async () => refuse('The release is only read.'),
  remove: async () => refuse('The release is only read.'),
})

const checked = async (rules: Plan, release: Release, approver: string, store: Store): Promise<ReleaseFiles['stamps']> => {
  const sum = (role: string): string => (release.files.find((item) => item.role === role) as Item).sha256
  if (!rules.flasherFits.includes(sum('flasher'))) refuse('The installer system of this release is not one this page knows.')
  if (!rules.rebootTools.includes(sum('reboot-arg'))) refuse('The restart tool of this release is not one this page knows.')
  if ([sum('uboot_a'), sum('uboot_b')].some((value) => rules.knownUboot.includes(value))) refuse('The release holds the U-Boot that an Echo already has.')
  const { a, b } = inspectNewPair(await load(store, 'uboot_a'), await load(store, 'uboot_b'))
  const sums = parseSums(text(await load(store, 'sums')))
  const [first, ...others] = sums
  if (!first || others.length > 0) return refuse('The release holds more or less than one system.')
  const [version, files] = first
  if (PACKAGE_FILES.some((name) => files.get(name) !== sum(name))) refuse('The list of the system files does not match the release.')
  const builds: Build[] = [await checkVersion(store, version, sums, 'a'), await checkVersion(store, version, sums, 'b')]
  buildId(await load(store, SYSTEM, capacity('system_a')))
  checkApproved(openApproved(await load(store, 'approved'), approver), builds)
  return { a, b }
}

export const releaseLoader = (rules: Plan, bundled: Bundled | null, download: Download): LoadRelease => {
  const files = new Map<string, Source>()
  return async (progress) => {
    const offered = offer(rules, bundled)
    if (offered.kind === 'refused') return refuse(offered.text)
    if (offered.kind === 'none' || !bundled) return refuse('There is no official OpenDot release for this installer yet. Nothing can be installed.')
    const signed = { json: utf8(bundled.json), signature: utf8(bundled.signature) }
    const release = openRelease(rules, signed.json, signed.signature)
    files.set('ram-uboot', bytesSource(offered.image.copy()))
    const total = release.files.reduce((sum, item) => sum + item.bytes, 0)
    let before = 0
    for (const item of release.files) {
      if (!files.has(item.role)) {
        const blob = await received(download, item, (done) => progress(before + done, total))
        files.set(item.role, { size: blob.size, read: async (offset, length) => new Uint8Array(await blob.slice(offset, offset + length).arrayBuffer()) })
      }
      before += item.bytes
      progress(before, total)
    }
    const { approver } = JSON.parse(bundled.json) as { approver: string }
    const stamps = await refusing(() => checked(rules, release, approver, stored(files)))
    const open = async (role: string): Promise<Source> => files.get(role) ?? refuse('The release does not list this file.')
    return {
      release, signed, image: offered.image, stamps, open,
      load: async (role) => {
        const source = await open(role)
        return source.read(0, source.size)
      },
    }
  }
}

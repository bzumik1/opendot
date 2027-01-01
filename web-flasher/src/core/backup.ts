import { text, utf8 } from './bytes'
import type { Manifest, Part } from './journal'
import type { Mtd, Od1 } from './od1'
import { plan } from './plan'
import { digestSource, load, save, type Store } from './store'
import { Stop } from './stop'
import { RAW_PEB, type RawSource } from './ubi'

const MANIFEST = 'backup/manifest.json'
export const GEOMETRY_LIMIT = 2 ** 32
const { nandChunk, peb, page, oob } = plan.limits

export const partPath = (part: { mtd: number; index: number }): string =>
  `backup/mtd${part.mtd}/${String(part.index).padStart(4, '0')}`

const whole = (value: unknown): boolean => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0

const wholePart = (part: Partial<Part> | null): boolean =>
  part !== null && typeof part === 'object' && whole(part.mtd) && whole(part.index) && whole(part.offset) && whole(part.length) && whole(part.bytes) &&
  typeof part.sha256 === 'string' && /^[0-9a-f]{64}$/.test(part.sha256) && Array.isArray(part.ecc) && part.ecc.every(whole) && typeof part.boot === 'string'

const wholeMtd = (mtd: Partial<Manifest['mtds'][number]> | null): boolean =>
  mtd !== null && typeof mtd === 'object' && whole(mtd.index) && [mtd.size, mtd.erase, mtd.write, mtd.oob].every((value) => whole(value) && value !== 0) &&
  typeof mtd.name === 'string'

export const shapedManifest = (value: Partial<Manifest> | null): value is Manifest =>
  value?.version === 1 && Array.isArray(value.parts) && Array.isArray(value.mtds) && value.mtds.every(wholeMtd) && value.parts.every(wholePart) &&
  typeof value.complete === 'boolean'

export const readManifest = async (store: Store): Promise<Manifest | null> => {
  if (!(await store.open(MANIFEST))) return null
  let manifest: Partial<Manifest> | null
  try {
    manifest = JSON.parse(text(await load(store, MANIFEST, 1048576))) as Partial<Manifest> | null
  } catch {
    manifest = null
  }
  if (!shapedManifest(manifest)) throw new Stop('E_SESSION', 'The backup list is damaged.')
  return manifest
}

export const geometry = (mtds: Mtd[], rules: typeof plan = plan): Manifest['mtds'] => {
  const { mtdCount, ubiMtd } = rules.device
  const { peb, page, oob } = rules.limits
  if (mtds.length !== mtdCount) throw new Stop('E_DEVICE', `The Echo shows ${mtds.length} flash partitions instead of ${mtdCount}.`)
  let total = 0
  mtds.forEach((mtd, index) => {
    total += mtd.size
    const flags = index === ubiMtd ? '0x400' : '0x0'
    if (
      mtd.index !== index || mtd.flags !== flags || mtd.erase !== peb || mtd.write !== page || mtd.oob !== oob ||
      mtd.size <= 0 || mtd.size % peb !== 0 || total > GEOMETRY_LIMIT
    ) {
      throw new Stop('E_DEVICE', `The flash partition mtd${mtd.index} is not the one this kit knows.`)
    }
  })
  if (mtds[ubiMtd]?.name !== 'ubi0') throw new Stop('E_DEVICE', 'The last flash partition is not ubi0.')
  return mtds.map(({ index, size, erase, write, oob: spare, name }) => ({ index, size, erase, write, oob: spare, name }))
}

export const backupSize = (mtds: Manifest['mtds']): number =>
  mtds.reduce((sum, mtd) => sum + mtd.size + (mtd.size / mtd.write) * mtd.oob, 0)

const partCount = (mtds: Manifest['mtds']): number => mtds.reduce((sum, mtd) => sum + Math.ceil(mtd.size / nandChunk), 0)

export const expectedParts = (mtds: Manifest['mtds'], rules: typeof plan = plan): { mtd: number; index: number; offset: number; length: number }[] =>
  mtds.flatMap((mtd) =>
    Array.from({ length: Math.ceil(mtd.size / rules.limits.nandChunk) }, (_, index) => ({
      mtd: mtd.index,
      index,
      offset: index * rules.limits.nandChunk,
      length: Math.min(rules.limits.nandChunk, mtd.size - index * rules.limits.nandChunk),
    })),
  )

const partGood = async (store: Store, part: Part): Promise<boolean> => {
  const source = await store.open(partPath(part))
  return source !== null && source.size === part.bytes && (await digestSource(source)).sha256 === part.sha256
}

export const runBackup = async (
  od: Od1,
  store: Store,
  boot: string,
  progress: (done: number, total: number) => void,
  onReplaced: () => Promise<void>,
): Promise<Manifest> => {
  const mtds = geometry(await od.mtds())
  const present = await readManifest(store)
  if (present && JSON.stringify(present.mtds) !== JSON.stringify(mtds)) {
    throw new Stop('E_DEVICE', 'This folder holds the backup of another Echo.')
  }
  const manifest: Manifest = present ?? { version: 1, mtds, parts: [], complete: false }
  const total = backupSize(mtds)
  let done = 0
  manifest.complete = false
  for (const want of expectedParts(mtds)) {
    const at = manifest.parts.findIndex((part) => part.mtd === want.mtd && part.index === want.index)
    const old = manifest.parts[at]
    const good = old !== undefined && (await partGood(store, old))
    if (!good || old.boot !== boot) {
      const read = await od.nand(want.mtd, want.offset, want.length)
      if (!good || read.sha256 !== old.sha256) {
        const base = done
        const data = await od.get('chunk', read.size, read.sha256, (part) => progress(base + part, total))
        await onReplaced()
        await save(store, partPath(want), data)
      }
      const part: Part = { ...want, bytes: read.size, sha256: read.sha256, ecc: read.ecc, boot }
      if (!(await partGood(store, part))) throw new Stop('E_DISK', 'A backup part could not be read back from the disk.')
      if (at < 0) manifest.parts.push(part)
      else manifest.parts[at] = part
      await save(store, MANIFEST, utf8(`${JSON.stringify(manifest)}\n`))
      await od.remove('chunk')
    }
    done += want.length + (want.length / page) * oob
    progress(done, total)
  }
  manifest.complete = true
  await save(store, 'backup/SHA256SUMS', utf8(manifest.parts.map((part) => `${part.sha256}  ${partPath(part).slice(7)}\n`).join('')))
  await save(store, MANIFEST, utf8(`${JSON.stringify(manifest)}\n`))
  return manifest
}

export const verifyBackup = async (store: Store, progress?: (done: number, total: number) => void): Promise<Manifest> => {
  const manifest = await readManifest(store)
  if (!manifest?.complete) throw new Stop('E_BACKUP', 'The backup is not complete. Nothing is written without it.')
  if (manifest.mtds.length !== plan.device.mtdCount || partCount(manifest.mtds) !== manifest.parts.length) {
    throw new Stop('E_BACKUP', 'The backup is not complete. Nothing is written without it.')
  }
  const want = expectedParts(manifest.mtds)
  const total = backupSize(manifest.mtds)
  let done = 0
  for (const [i, part] of manifest.parts.entries()) {
    const expected = want[i]
    if (
      !expected || part.mtd !== expected.mtd || part.index !== expected.index || part.offset !== expected.offset ||
      part.length !== expected.length || part.bytes !== part.length + (part.length / page) * oob || !(await partGood(store, part))
    ) {
      throw new Stop('E_BACKUP', `The backup part ${partPath(part)} is missing or damaged. Nothing is written without a whole backup.`)
    }
    done += part.bytes
    progress?.(done, total)
  }
  return manifest
}

export const ubiSource = (store: Store, manifest: Manifest): RawSource => {
  const mtd = manifest.mtds[plan.device.ubiMtd]
  if (!mtd) throw new Stop('E_BACKUP', 'The backup is not complete. Nothing is written without it.')
  const size = (nandChunk / peb) * RAW_PEB
  let cached: { index: number; data: Uint8Array } | null = null
  return {
    pebs: mtd.size / peb,
    read: async (offset, length) => {
      const index = Math.floor(offset / size)
      if (cached?.index !== index) cached = { index, data: await load(store, partPath({ mtd: mtd.index, index })) }
      const start = offset - index * size
      if (start + length > cached.data.length) throw new Stop('E_BACKUP', 'The backup is cut off.')
      return cached.data.subarray(start, start + length)
    },
  }
}

export const eccOffsets = (manifest: Manifest): number[] =>
  manifest.parts.filter((part) => part.mtd === plan.device.ubiMtd).flatMap((part) => part.ecc)

import { expect, test, vi } from 'vitest'
import { utf8 } from '../../src/core/bytes'
import { readManifest, verifyBackup } from '../../src/core/backup'
import { newJournal, readJournal, writeJournal } from '../../src/core/journal'
import { plan } from '../../src/core/plan'
import { bytesSource, type Store } from '../../src/core/store'

const memory = (files: Record<string, string> = {}): Store & { files: Map<string, Uint8Array> } => {
  const held = new Map<string, Uint8Array>(Object.entries(files).map(([path, data]) => [path, utf8(data)]))
  return {
    label: 'memory',
    files: held,
    open: async (path) => {
      const data = held.get(path)
      return data ? bytesSource(new Uint8Array(data)) : null
    },
    create: async (path) => {
      const parts: number[] = []
      return {
        write: async (data) => void parts.push(...data),
        close: async () => void held.set(path, Uint8Array.from(parts)),
      }
    },
    remove: async (path) => void held.delete(path),
  }
}

test('a journal comes back as it was written', async () => {
  const store = memory()
  const journal = newJournal()
  await writeJournal(store, journal)
  expect(await readJournal(store)).toEqual(journal)
})

test.each([
  ['cut in the middle', '{"version": 1, "nonce"'],
  ['null', 'null'],
  ['another version', JSON.stringify({ ...newJournal(), version: 2 })],
  ['a position outside of the plan', JSON.stringify({ ...newJournal(), position: 99 })],
  ['an unknown mode', JSON.stringify({ ...newJournal(), mode: 'skip' })],
  ['a file without a hash', JSON.stringify({ ...newJournal(), files: { x: { path: 'x', bytes: 1 } } })],
  ['reports of another shape', JSON.stringify({ ...newJournal(), reports: {} })],
  ['no usable revision', JSON.stringify({ ...newJournal(), revision: -1 })],
  ['a position after a report that never came', JSON.stringify({ ...newJournal(), position: 5 })],
  ['an opened flash without an identity', JSON.stringify({ ...newJournal(), attached: true, idmePeb: 4 })],
  ['an opened flash without the place of the identity', JSON.stringify({ ...newJournal(), attached: true, volumes: { idme_nand: '0'.repeat(64) } })],
  ['a provision state of another type', JSON.stringify({ ...newJournal(), provision: true })],
  ['a negative record number', JSON.stringify({ ...newJournal(), seq: -1 })],
  ['a negative place of the identity', JSON.stringify({ ...newJournal(), idmePeb: -1 })],
  ['a negative step to go back to', JSON.stringify({ ...newJournal(), resume: -5 })],
  ['a step to go back to outside of the plan', JSON.stringify({ ...newJournal(), resume: 99 })],
])('a damaged journal is refused: %s', async (_, content) => {
  await expect(readJournal(memory({ 'session.json': content }))).rejects.toMatchObject({ code: 'E_SESSION' })
})

test('a folder of the simple installation is refused', async () => {
  const store = memory({ 'simple.json': '{}' })
  await expect(readJournal(store)).rejects.toMatchObject({ code: 'E_SESSION' })
  expect([...store.files.keys()]).toEqual(['simple.json'])
})

const mtd = { index: 0, size: 4096, erase: 4096, write: 2048, oob: 64, name: 'x' }

const part = { mtd: 0, index: 0, offset: 0, length: 4, bytes: 4, sha256: '0'.repeat(64), ecc: [], boot: 'x' }

test.each([
  ['cut in the middle', '{"version": 1, "parts": ['],
  ['null', 'null'],
  ['no partitions', JSON.stringify({ version: 1, parts: [], complete: true })],
  ['a part without a hash', JSON.stringify({ version: 1, mtds: [], parts: [{ ...part, sha256: undefined }], complete: true })],
  ['a part with a negative offset', JSON.stringify({ version: 1, mtds: [], parts: [{ ...part, offset: -1 }], complete: true })],
  ...([
    ['an empty partition', { size: 0 }],
    ['a negative size', { size: -4096 }],
    ['a fraction of a size', { size: 4096.5 }],
    ['a size beyond every number', { size: 1e308 }],
    ['no erase size', { erase: 0 }],
    ['no page size', { write: 0 }],
    ['no spare size', { oob: 0 }],
    ['a size that is text', { size: '4096' }],
    ['a negative number of a partition', { index: -1 }],
    ['a name that is not text', { name: 5 }],
    ['no name', { name: undefined }],
  ] as const).map(([name, change]) => [name, JSON.stringify({ version: 1, mtds: [{ ...mtd, ...change }], parts: [], complete: true })] as [string, string]),
  ['a partition that is null', JSON.stringify({ version: 1, mtds: [null], parts: [], complete: true })],
  ['no word on whether it is complete', JSON.stringify({ version: 1, mtds: [], parts: [] })],
  ['a completeness that is text', JSON.stringify({ version: 1, mtds: [], parts: [], complete: 'false' })],
  ...([
    ['text', '0'],
    ['negative', -1],
    ['a fraction', 1.5],
    ['null', null],
  ] as const).map(([name, place]) => [`a corrected place that is ${name}`, JSON.stringify({ version: 1, mtds: [], parts: [{ ...part, ecc: [0, place] }], complete: true })] as [string, string]),
])('a damaged backup list is refused: %s', async (_, content) => {
  await expect(readManifest(memory({ 'backup/manifest.json': content }))).rejects.toMatchObject({ code: 'E_SESSION' })
})

test('a whole backup list is read', async () => {
  const manifest = { version: 1, mtds: [mtd], parts: [{ ...part, ecc: [0, 4096] }], complete: false }
  expect(await readManifest(memory({ 'backup/manifest.json': JSON.stringify(manifest) }))).toEqual(manifest)
})

test('a partition too large for the parts of the list is refused before its parts are listed', async () => {
  const mtds = Array.from({ length: plan.device.mtdCount }, (_, index) => ({ ...mtd, index, size: Number.MAX_SAFE_INTEGER }))
  const store = memory({ 'backup/manifest.json': JSON.stringify({ version: 1, mtds, parts: [part], complete: true }) })
  const real = Array.from
  const guard = vi.spyOn(Array, 'from').mockImplementation(((source: ArrayLike<unknown>, map?: (value: unknown, index: number) => unknown) => {
    if (source.length > 100000) throw new Error('the parts were listed')
    return map ? real(source, map) : real(source)
  }) as typeof Array.from)
  try {
    await expect(verifyBackup(store)).rejects.toMatchObject({ code: 'E_BACKUP' })
  } finally {
    guard.mockRestore()
  }
})

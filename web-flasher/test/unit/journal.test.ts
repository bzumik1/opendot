import { expect, test } from 'vitest'
import { utf8 } from '../../src/core/bytes'
import { readManifest } from '../../src/core/backup'
import { newJournal, readJournal, writeJournal } from '../../src/core/journal'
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
])('a damaged journal is refused: %s', async (_, content) => {
  await expect(readJournal(memory({ 'session.json': content }))).rejects.toMatchObject({ code: 'E_SESSION' })
})

const part = { mtd: 0, index: 0, offset: 0, length: 4, bytes: 4, sha256: '0'.repeat(64), ecc: [], boot: 'x' }

test.each([
  ['cut in the middle', '{"version": 1, "parts": ['],
  ['null', 'null'],
  ['no partitions', JSON.stringify({ version: 1, parts: [], complete: true })],
  ['a part without a hash', JSON.stringify({ version: 1, mtds: [], parts: [{ ...part, sha256: undefined }], complete: true })],
  ['a part with a negative offset', JSON.stringify({ version: 1, mtds: [], parts: [{ ...part, offset: -1 }], complete: true })],
])('a damaged backup list is refused: %s', async (_, content) => {
  await expect(readManifest(memory({ 'backup/manifest.json': content }))).rejects.toMatchObject({ code: 'E_SESSION' })
})

test('a whole backup list is read', async () => {
  const manifest = { version: 1, mtds: [], parts: [part], complete: true }
  expect(await readManifest(memory({ 'backup/manifest.json': JSON.stringify(manifest) }))).toEqual(manifest)
})

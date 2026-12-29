import { beforeAll, describe, expect, test } from 'vitest'
import type { AccessFiles } from '../../src/core/access'
import { layout } from '../../src/core/archive'
import { partPath } from '../../src/core/backup'
import { concat, sha, utf8, type Bytes } from '../../src/core/bytes'
import { capture, journalLine, readJournal, type Head, type Note, type Sealed } from '../../src/core/capture'
import { plan } from '../../src/core/plan'
import { openVault, type PrivateVault } from '../../src/host/vault'
import { JOURNAL_LIMIT, keeper } from '../../src/host/vault.worker'
import { backupOf, rules, signedRelease, table, unitFiles, wideRules, writeArchive, type Backup, type Signature } from '../../testkit/archive'
import { BOOT, OTHER_BOOT, releaseFiles, smallBackup, softEcho, type SoftEcho } from '../../testkit/vault'
import { channelTo, fakeShelf, type FakeShelf } from '../../testkit/vault-shelf'

const { page } = plan.limits
const PIECES = 9
const FIRST = 'backup/mtd0/0000'
const THIRD = 'backup/mtd2/0000'
const UBI = 'backup/mtd7/0000'
const LAST = 'backup/mtd7/0001'

let signature: Signature
let unit: AccessFiles
let backup: Backup
let undisturbed: Bytes

beforeAll(() => {
  signature = signedRelease()
  unit = unitFiles()
  backup = smallBackup()
  undisturbed = fileOf()
})

const fileOf = (of: Backup = backup, signed: Signature = signature, files: AccessFiles = unit): Bytes => writeArchive(of, signed, files).file

const newVault = (shelf: FakeShelf, chosen = rules): PrivateVault =>
  openVault(() => {
    const view = shelf.view()
    return channelTo(keeper(view, chosen), view.release)
  })

interface Options {
  echo?: SoftEcho
  boot?: string
  signed?: Signature
  vault?: PrivateVault
  progress?: (done: number, total: number) => void
}

const read = (shelf: FakeShelf, { echo = softEcho(backup), boot = BOOT, signed = signature, vault = newVault(shelf), progress }: Options = {}) =>
  capture({ rules, od: echo.od, boot, vault, signed: signed.signed, open: releaseFiles(signed), progress })

const run = async (shelf: FakeShelf, options: Options = {}): Promise<Sealed> => {
  const vault = options.vault ?? newVault(shelf)
  try {
    return await (await read(shelf, { ...options, vault })).seal(unit)
  } finally {
    vault.drop()
  }
}

const file = (shelf: FakeShelf): Bytes => shelf.bytes('backup.tar')

const same = (shelf: FakeShelf, wanted: Bytes = undisturbed): void => {
  expect(file(shelf).length).toBe(wanted.length)
  expect(sha(file(shelf))).toBe(sha(wanted))
}

const entries = () => layout(rules, backup.manifest.mtds, signature.release, signature.signed.json.length, signature.signed.signature.length)

const entryOf = (name: string) => entries().entries.find((entry) => entry.name === name) as ReturnType<typeof entries>['entries'][number]

const complete = async (of: Backup = backup): Promise<FakeShelf> => {
  const shelf = fakeShelf()
  await run(shelf, { echo: softEcho(of) })
  return shelf
}

const begun = async (): Promise<FakeShelf> => {
  const shelf = await complete()
  shelf.files.set('backup.tar', { data: file(shelf).slice(0, entries().tail) })
  return shelf
}

const again = async (shelf: FakeShelf, of: Backup = backup, options: Options = {}): Promise<SoftEcho> => {
  const echo = softEcho(of)
  await run(shelf, { ...options, echo })
  return echo
}

const journalOf = (shelf: FakeShelf): [Head, ...Note[]] => readJournal(shelf.bytes('journal')).entries as [Head, ...Note[]]

const setJournal = (shelf: FakeShelf, data: Bytes): void => {
  shelf.files.set('journal', { data })
}

const rewrite = (shelf: FakeShelf, change: (rows: Record<string, unknown>[]) => unknown[]): void => {
  const rows = readJournal(shelf.bytes('journal')).entries as Record<string, unknown>[]
  setJournal(shelf, concat(...change(rows).map((row) => journalLine(row as unknown as Note))))
}

const lineOf = (shelf: FakeShelf, name: string): Note => {
  const [, ...notes] = journalOf(shelf)
  return notes.filter((note) => `backup/mtd${note.mtd}/${String(note.index).padStart(4, '0')}` === name).at(-1) as Note
}

const changed = (of: Backup, name: string, fields: Partial<Note>): Backup => {
  const out = structuredClone(of)
  Object.assign(out.manifest.parts.find((part) => partPath(part) === name)!, fields)
  return out
}

const finished = async (files: AccessFiles = unit): Promise<FakeShelf> => {
  const shelf = fakeShelf()
  const vault = newVault(shelf)
  await (await read(shelf, { vault })).seal(files)
  vault.drop()
  return shelf
}

const resume = async (shelf: FakeShelf, options: Options = {}) => {
  const vault = newVault(shelf)
  const echo = options.echo ?? softEcho(backup)
  const reading = await read(shelf, { ...options, echo, vault })
  const sealed = await reading.seal(reading.former ?? unitFiles(5))
  vault.drop()
  return { echo, former: reading.former, sealed }
}

const altered = (data: Bytes): Bytes => {
  const out = data.slice()
  out[100] = (out[100] as number) ^ 1
  return out
}

const gate = () => {
  let open = (): void => {}
  const closed = new Promise<void>((resolve) => {
    open = resolve
  })
  return { closed, open }
}

const holdAt = (echo: SoftEcho, name: string, nth: number) => {
  const held = gate()
  const reached = gate()
  let seen = 0
  echo.before = (command) => {
    if (command.name !== name || ++seen !== nth) return
    reached.open()
    return held.closed
  }
  return { reached: reached.closed, release: held.open }
}

describe('an undisturbed reading', () => {
  test('makes the file in its final layout, byte for byte', async () => {
    const shelf = fakeShelf()
    const echo = softEcho(backup)
    const sealed = await run(shelf, { echo })
    same(shelf)
    expect(sealed).toMatchObject({ boot: BOOT, size: undisturbed.length })
    expect(sealed.expected).toEqual({ manifest: backup.manifest, signed: signature.signed, unit })
    expect(sealed.reading).toMatch(/^[0-9a-f]{16}$/)
    expect(sealed.stale()).toBe(true)
    expect(echo.count('nand')).toBe(2 * PIECES)
    expect(echo.count('get')).toBe(PIECES)
    expect(echo.asked.at(-1)).toMatchObject({ name: 'rm', words: ['rm', 'chunk'] })
    expect(shelf.locked.size).toBe(0)
  })

  test('passes the check in the worker, against what was meant to be written and without it', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const reading = await read(shelf, { vault })
    const sealed = await reading.seal(unit)
    for (const expected of [sealed.expected, null]) {
      expect(await vault.check(expected)).toMatchObject({ size: undisturbed.length, sha256: sha(undisturbed), manifest: backup.manifest })
    }
    expect(sha(new Uint8Array(await (await vault.file()).arrayBuffer()))).toBe(sha(undisturbed))
    expect(sealed.reading).toBe(reading.number)
    vault.drop()
  })

  test('writes a journal line only after the piece is written and flushed', async () => {
    const shelf = await complete()
    const rows = journalOf(shelf)
    expect(rows[0]).toMatchObject({ version: 1, mtds: backup.manifest.mtds, release: sha(signature.signed.json) })
    expect(rows.slice(1)).toEqual(backup.manifest.parts.map(({ mtd, index, sha256, ecc, boot }) => ({ mtd, index, sha256, ecc, boot })))
    const writing = shelf.log.filter((operation) => operation.kind === 'write' || operation.kind === 'flush')
    const first = writing.findIndex((operation) => operation.kind === 'write' && operation.name === 'backup.tar')
    expect(writing.slice(first, first + 4).map((operation) => `${operation.kind} ${operation.name}`))
      .toEqual(['write backup.tar', 'flush backup.tar', 'write journal', 'flush journal'])
  })

  test('counts the bytes of every entry it has finished', async () => {
    const seen: [number, number][] = []
    await run(fakeShelf(), { progress: (done, total) => seen.push([done, total]) })
    const total = entries().entries.reduce((sum, entry) => sum + entry.size, 0)
    expect(seen.every((step) => step[1] === total)).toBe(true)
    expect(seen[0]).toEqual([0, total])
    expect(seen.at(-1)).toEqual([total, total])
    let done = 0
    for (const entry of entries().entries) expect(seen.map((step) => step[0])).toContain((done += entry.size))
  })

  test('has another reading number every time it begins from nothing', async () => {
    expect((await run(fakeShelf())).reading).not.toBe((await run(fakeShelf())).reading)
  })

  test('is refused before anything is touched when the release is not signed as it should be', async () => {
    const shelf = fakeShelf()
    const echo = softEcho(backup)
    const signed = { ...signature, signed: { ...signature.signed, signature: utf8('0'.repeat(128)) } }
    await expect(run(shelf, { echo, signed })).rejects.toMatchObject({ code: 'E_RELEASE' })
    expect(echo.asked).toEqual([])
    expect(shelf.log).toEqual([])
  })

  test('is refused when the Echo does not show the partitions of this flash', async () => {
    const shelf = fakeShelf()
    const echo = softEcho(backup, backup.manifest.mtds.slice(0, -1))
    await expect(run(shelf, { echo })).rejects.toMatchObject({ code: 'E_DEVICE' })
    expect(echo.count('nand')).toBe(0)
  })
})

describe('after an interruption a second run ends with the file of an undisturbed one', () => {
  const operations = async (): Promise<FakeShelf['log']> => (await complete()).log

  const interrupted = async (index: number, fault: string) => {
    const shelf = fakeShelf()
    shelf.fail = (_, at) => (at === index ? fault : null)
    await expect(run(shelf)).rejects.toMatchObject({ code: 'E_DISK' })
    shelf.fail = () => null
    await run(shelf)
    same(shelf)
  }

  test('when any single operation of the storage fails', async () => {
    const log = await operations()
    const kinds = new Set(log.map((operation) => `${operation.kind} ${operation.name}`))
    for (const kind of ['find backup.tar', 'find journal', 'open journal', 'write backup.tar', 'write journal', 'flush backup.tar', 'flush journal', 'truncate backup.tar', 'getSize backup.tar', 'close backup.tar', 'close journal', 'file backup.tar']) {
      expect(kinds).toContain(kind)
    }
    expect(log[0]).toMatchObject({ kind: 'file', name: 'backup.tar' })
    for (let index = 0; index < log.length; index++) await interrupted(index, 'QuotaExceededError')
  }, 600000)

  test('when any single write is short', async () => {
    const writes = (await operations()).map((operation, index) => (operation.kind === 'write' && operation.length ? index : -1)).filter((index) => index >= 0)
    expect(writes.length).toBeGreaterThan(2 * PIECES)
    for (const index of writes) await interrupted(index, 'short')
  }, 600000)

  test('when the link is lost at any command of the Echo', async () => {
    const clean = softEcho(backup)
    await run(fakeShelf(), { echo: clean })
    for (let index = 0; index < clean.asked.length; index++) {
      const shelf = fakeShelf()
      const echo = softEcho(backup)
      echo.before = () => {
        if (echo.asked.length === index + 1) echo.unplug()
      }
      await expect(run(shelf, { echo })).rejects.toMatchObject({ code: 'E_LINK' })
      await run(shelf)
      same(shelf)
    }
  }, 600000)

  test('and reads again only what was not finished', async () => {
    const shelf = fakeShelf()
    const echo = softEcho(backup)
    echo.before = (command) => {
      if (command.name === 'nand' && command.path === THIRD) echo.unplug()
    }
    await expect(run(shelf, { echo })).rejects.toMatchObject({ code: 'E_LINK' })
    const reading = journalOf(shelf)[0].reading
    const next = await again(shelf)
    expect(next.count('get')).toBe(PIECES - 2)
    expect(next.count('nand', FIRST)).toBe(1)
    expect(journalOf(shelf)[0].reading).toBe(reading)
    same(shelf)
  })
})

describe('going on', () => {
  test('keeps every piece of the same start after asking the Echo once for it', async () => {
    const shelf = await complete()
    const journal = shelf.bytes('journal').slice()
    const seen: number[] = []
    const echo = await again(shelf, backup, { progress: (done) => seen.push(done) })
    expect(echo.count('nand')).toBe(PIECES)
    expect(echo.count('get')).toBe(0)
    let done = 0
    for (const entry of entries().entries) expect(seen).toContain((done += entry.size))
    expect(shelf.bytes('journal')).toEqual(journal)
    same(shelf)
  })

  test('drops a cut last line and cuts the journal back to the sound ones', async () => {
    const shelf = await begun()
    setJournal(shelf, shelf.bytes('journal').slice(0, -1))
    expect((await again(shelf)).count('get')).toBe(1)
    expect((await again(shelf)).count('get')).toBe(0)
    same(shelf)
  })

  test('trusts no line behind a damaged one', async () => {
    const shelf = await begun()
    const journal = shelf.bytes('journal').slice()
    const lines: number[] = []
    journal.forEach((byte, at) => byte === 10 && lines.push(at))
    const fourth = lines[2] as number
    const digit = fourth + new TextDecoder().decode(journal.subarray(fourth)).indexOf('"boot":"') + 8
    journal[digit] = (journal[digit] as number) ^ 1
    setJournal(shelf, journal)
    expect((await again(shelf)).count('get')).toBe(PIECES - 2)
    expect((await again(shelf)).count('get')).toBe(0)
    same(shelf)
  })

  test.each<[string, Bytes]>([
    ['is not JSON', concat(utf8('{'), utf8(` ${sha(utf8('{')).slice(0, 8)}\n`))],
    ['is not text', concat(Uint8Array.of(0xff), utf8(` ${sha(Uint8Array.of(0xff)).slice(0, 8)}\n`))],
    ['is shorter than a check', utf8('1\n')],
  ])('stops at a line that %s', async (_, line) => {
    const shelf = await begun()
    const [head, ...rows] = journalOf(shelf)
    setJournal(shelf, concat(journalLine(head), journalLine(rows[0] as Note), line, ...rows.slice(1).map(journalLine)))
    expect((await again(shelf)).count('get')).toBe(PIECES - 1)
    expect((await again(shelf)).count('get')).toBe(0)
    same(shelf)
  })

  test('takes no harm from a line that says nothing', async () => {
    const shelf = await begun()
    rewrite(shelf, (rows) => [...rows, null, 7, {}])
    expect((await again(shelf)).count('get')).toBe(0)
    same(shelf)
  })

  test.each<[string, (rows: Record<string, unknown>[]) => unknown[]]>([
    ['another version', ([head, ...rows]) => [{ ...head, version: 2 }, ...rows]],
    ['no reading number', ([head, ...rows]) => [{ version: head!.version, mtds: head!.mtds, release: head!.release }, ...rows]],
    ['another partition table', ([head, ...rows]) => [{ ...head, mtds: [] }, ...rows]],
    ['another release', ([head, ...rows]) => [{ ...head, release: sha(utf8('other')) }, ...rows]],
    ['something more', ([head, ...rows]) => [{ ...head, more: 1 }, ...rows]],
    ['nothing', ([, ...rows]) => [null, ...rows]],
  ])('begins from nothing when the first line holds %s', async (_, change) => {
    const shelf = await begun()
    const reading = journalOf(shelf)[0].reading
    rewrite(shelf, change)
    expect((await again(shelf)).count('get')).toBe(PIECES)
    expect(journalOf(shelf)[0].reading).not.toBe(reading)
    expect((await again(shelf)).count('get')).toBe(0)
    same(shelf)
  })

  test('begins from nothing when the first line is damaged', async () => {
    const shelf = await begun()
    const journal = shelf.bytes('journal').slice()
    journal[3] = (journal[3] as number) ^ 1
    setJournal(shelf, journal)
    expect((await again(shelf)).count('get')).toBe(PIECES)
    same(shelf)
  })

  test('begins from nothing for another release', async () => {
    const shelf = await complete()
    const other = signedRelease('0.1-test', 300)
    expect((await again(shelf, backup, { signed: other })).count('get')).toBe(PIECES)
    same(shelf, fileOf(backup, other))
  })

  test.each<[string, Record<string, unknown>]>([
    ['another hash', { sha256: sha(utf8('other')) }],
    ['no hash', { sha256: undefined }],
    ['no list of error places', { ecc: undefined }],
    ['error places that are no list', { ecc: {} }],
    ['an error place that is text', { ecc: [String(page)] }],
    ['an error place inside a page', { ecc: [1] }],
    ['an error place before its piece', { ecc: [-page] }],
    ['an error place behind its piece', { ecc: [rules.limits.nandChunk] }],
    ['no start of the flasher', { boot: undefined }],
    ['a start of the flasher that is no text', { boot: 7 }],
    ['a start of the flasher in a list', { boot: [BOOT] }],
    ['a start of the flasher that is no boot id', { boot: 'x'.repeat(36) }],
    ['a boot id with something in front', { boot: `x${BOOT}` }],
    ['a boot id with something behind', { boot: `${BOOT}x` }],
  ])('reads a piece again when its line has %s', async (_, change) => {
    const shelf = await begun()
    rewrite(shelf, (rows) => rows.map((row, at) => (at === 1 ? { ...row, ...change } : row)))
    const echo = await again(shelf)
    expect(echo.count('get')).toBe(1)
    expect(echo.count('get') && echo.count('nand', FIRST)).toBe(2)
    same(shelf)
  })

  test('reads a piece again when its bytes in the file have changed', async () => {
    const shelf = await complete()
    const at = entryOf(THIRD).data + 1000
    file(shelf)[at] = (file(shelf)[at] as number) ^ 1
    const echo = await again(shelf)
    expect(echo.count('get')).toBe(1)
    expect(echo.count('nand', THIRD)).toBe(2)
    same(shelf)
  })

  test('writes the header of a kept piece again', async () => {
    const shelf = await complete()
    const { header } = entryOf(THIRD)
    file(shelf).fill(0, header, header + 512)
    expect((await again(shelf)).count('get')).toBe(0)
    same(shelf)
  })

  test('after another start keeps the pieces with the start that they were read in', async () => {
    const shelf = await complete()
    const echo = softEcho(smallBackup(5000, OTHER_BOOT))
    const sealed = await run(shelf, { echo, boot: OTHER_BOOT })
    expect(echo.count('get')).toBe(0)
    expect(echo.count('nand')).toBe(PIECES)
    expect(sealed.boot).toBe(OTHER_BOOT)
    expect(sealed.expected.manifest).toEqual(backup.manifest)
    same(shelf)
  })

  test('after another start reads a changed piece again', async () => {
    const shelf = await complete()
    const after = smallBackup(5000, OTHER_BOOT)
    const data = altered(after.pieces.get(THIRD) as Bytes)
    after.pieces.set(THIRD, data)
    const echo = await again(shelf, after, { boot: OTHER_BOOT })
    expect(echo.count('get')).toBe(1)
    expect(echo.count('nand', THIRD)).toBe(3)
    const wanted = structuredClone(backup)
    wanted.pieces.set(THIRD, data)
    Object.assign(wanted.manifest.parts.find((part) => partPath(part) === THIRD)!, { sha256: sha(data), boot: OTHER_BOOT })
    same(shelf, fileOf(wanted))
  })

  test('adds error places that the fresh answer newly brings, and keeps them', async () => {
    const shelf = await complete()
    const wanted = structuredClone(backup)
    const part = wanted.manifest.parts.find((entry) => partPath(entry) === UBI)!
    const added = part.ecc[0]! - page
    const echo = softEcho(backup)
    echo.reading = (command, data, ecc) => ({ data, ecc: command.path === UBI ? [added] : ecc })
    await run(shelf, { echo, boot: OTHER_BOOT })
    part.ecc = [added, ...part.ecc]
    same(shelf, fileOf(wanted))
    expect(lineOf(shelf, UBI)).toMatchObject({ ecc: part.ecc, boot: BOOT })
    await again(shelf)
    same(shelf, fileOf(wanted))
  })

  test('reads a piece anew when its line fits the bytes in the file and not the Echo', async () => {
    const shelf = await complete()
    const at = entryOf(THIRD).data + 1000
    file(shelf)[at] = (file(shelf)[at] as number) ^ 1
    const claimed = sha(file(shelf).subarray(entryOf(THIRD).data, entryOf(THIRD).data + entryOf(THIRD).size))
    rewrite(shelf, (rows) => rows.map((row) => (row.mtd === 2 ? { ...row, sha256: claimed } : row)))
    const echo = await again(shelf)
    expect(echo.count('get')).toBe(1)
    expect(echo.count('nand', THIRD)).toBe(3)
    same(shelf)
  })

  test('on another Echo with the same table takes nothing over', async () => {
    const shelf = await complete()
    const other = smallBackup(9000, OTHER_BOOT)
    const echo = await again(shelf, other, { boot: OTHER_BOOT })
    expect(echo.count('get')).toBe(PIECES)
    expect(echo.count('nand')).toBe(3 * PIECES)
    same(shelf, fileOf(other))
  })
})

describe('a finished file', () => {
  test.each([['the same start', BOOT], ['another start', OTHER_BOOT]])('gives back its access files and ends as the same bytes after %s of the flasher', async (_, boot) => {
    const files = unitFiles(3)
    const shelf = await finished(files)
    const { echo, former, sealed } = await resume(shelf, { boot, echo: softEcho(smallBackup(5000, boot)) })
    expect(former).toEqual(files)
    expect(sealed.boot).toBe(boot)
    expect(echo.count('nand')).toBe(PIECES)
    expect(echo.count('get')).toBe(0)
    same(shelf, fileOf(backup, signature, files))
  })

  test.each<[string, string]>([['first', FIRST], ['one in the middle', THIRD], ['last', LAST]])(
    'gives nothing back when the %s piece is not on the Echo any more',
    async (_, name) => {
      const shelf = await finished()
      const after = smallBackup()
      const data = altered(after.pieces.get(name) as Bytes)
      after.pieces.set(name, data)
      const { former } = await resume(shelf, { echo: softEcho(after) })
      expect(former).toBeNull()
      same(shelf, fileOf(changed(after, name, { sha256: sha(data) }), signature, unitFiles(5)))
    },
  )

  test('gives nothing back to another Echo with the same table and release', async () => {
    const shelf = await finished(unitFiles(3))
    const other = smallBackup(9000, OTHER_BOOT)
    const { former, echo } = await resume(shelf, { boot: OTHER_BOOT, echo: softEcho(other) })
    expect(former).toBeNull()
    expect(echo.count('get')).toBe(PIECES)
    same(shelf, fileOf(other, signature, unitFiles(5)))
  })

  test.each<[string, (journal: Bytes) => Bytes]>([
    ['is gone', () => new Uint8Array(0)],
    ['is damaged at its start', (journal) => journal.slice(1)],
    ['has lost its last line', (journal) => journal.slice(0, -1)],
  ])('ends as the same bytes when the journal %s, and notes its pieces anew', async (_, damage) => {
    const shelf = await finished()
    setJournal(shelf, damage(shelf.bytes('journal').slice()))
    const { former, echo, sealed } = await resume(shelf, { boot: OTHER_BOOT })
    expect(former).toEqual(unit)
    expect(echo.count('get')).toBe(0)
    expect(sealed.expected.manifest).toEqual(backup.manifest)
    same(shelf)
    for (const part of backup.manifest.parts) expect(lineOf(shelf, partPath(part))).toMatchObject({ sha256: part.sha256, ecc: part.ecc, boot: part.boot })
  })

  test.each<[string, Partial<Note>]>([
    ['another start of the flasher', { boot: OTHER_BOOT }],
    ['another hash', { sha256: sha(utf8('other')) }],
  ])('is believed before a journal line with %s, which is then put right', async (_, fields) => {
    const shelf = await finished()
    rewrite(shelf, (rows) => rows.map((row) => (row.mtd === 2 ? { ...row, ...fields } : row)))
    const { echo } = await resume(shelf)
    expect(echo.count('get')).toBe(0)
    same(shelf)
    expect(lineOf(shelf, THIRD)).toMatchObject({ sha256: backup.manifest.parts[2]!.sha256, boot: BOOT })
  })

  test.each<[string, Partial<Note>, number[]]>([
    ['the same hash', {}, [page]],
    ['another hash', { sha256: sha(utf8('other')) }, []],
    ['no boot id', { boot: 'x' }, []],
  ])('takes over the error places of a journal line with %s only when the line counts', async (_, fields, places) => {
    const shelf = await finished()
    rewrite(shelf, (rows) => rows.map((row) => (row.mtd === 2 ? { ...row, ecc: [page], ...fields } : row)))
    await resume(shelf)
    same(shelf, fileOf(changed(backup, THIRD, { ecc: places })))
    expect(lineOf(shelf, THIRD)).toMatchObject({ ecc: places, boot: BOOT })
  })

  test('with a start of the flasher in another shape is not believed about that piece', async () => {
    const shelf = fakeShelf()
    shelf.files.set('backup.tar', { data: fileOf(changed(backup, THIRD, { boot: 'x' })).slice() })
    const { echo, sealed } = await resume(shelf)
    expect(echo.count('get')).toBe(1)
    expect(echo.count('nand', THIRD)).toBe(2)
    expect(echo.count('nand')).toBe(PIECES + 1)
    expect(sealed.expected.manifest).toEqual(backup.manifest)
  })

  test.each<[string, () => number]>([
    ['a unit file', () => layout(rules, backup.manifest.mtds, signature.release, signature.signed.json.length, signature.signed.signature.length).tail + 512 + 5],
    ['SHA256SUMS', () => undisturbed.length - 1024 - 600],
  ])('gives nothing back with one bit flipped in %s, and its pieces are still kept', async (_, at) => {
    const shelf = await finished()
    const data = file(shelf)
    data[at()] = (data[at()] as number) ^ 1
    const { echo, former } = await resume(shelf)
    expect(former).toBeNull()
    expect(echo.count('get')).toBe(0)
    same(shelf, fileOf(backup, signature, unitFiles(5)))
  })

  test('of another release gives nothing back', async () => {
    const shelf = await finished()
    const other = signedRelease('0.1-test')
    expect((await resume(shelf, { signed: other })).former).toBeNull()
  })

  test('of another partition table gives nothing back', async () => {
    const shelf = await finished()
    const vault = newVault(shelf)
    expect((await read(shelf, { vault, echo: softEcho(backupOf(table(2))) })).former).toBeNull()
    vault.drop()
  })

  test('that is not there, or not finished, gives nothing back', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    expect((await read(shelf, { vault })).former).toBeNull()
    expect((await read(shelf, { vault })).former).toBeNull()
    vault.drop()
  })

  test.each<[string, (shelf: FakeShelf) => void]>([
    ['its journal', () => {}],
    ['a damaged journal', (shelf) => setJournal(shelf, shelf.bytes('journal').slice(1))],
  ])('stays whole while a new reading with %s is interrupted anywhere', async (_, damage) => {
    const shelf = await finished()
    damage(shelf)
    const journal = shelf.bytes('journal').slice()
    const clean = softEcho(backup)
    await resume(shelf, { echo: clean })
    for (let index = 0; index < clean.asked.length; index++) {
      setJournal(shelf, journal.slice())
      const echo = softEcho(backup)
      echo.before = () => {
        if (echo.asked.length === index + 1) echo.unplug()
      }
      await expect(run(shelf, { echo })).rejects.toMatchObject({ code: 'E_LINK' })
      same(shelf)
    }
  }, 600000)
})

describe('the memory of the Echo', () => {
  const differing = (times: number[]): SoftEcho => {
    const echo = softEcho(backup)
    let seen = 0
    echo.reading = (command, data, ecc) => ({ data: command.path === THIRD && times.includes(++seen) ? altered(data) : data, ecc })
    return echo
  }

  test.each<[string, number[], number]>([
    ['once', [2], 2],
    ['once, at the first reading', [1], 2],
    ['twice', [2, 4], 3],
  ])('differs %s: the piece is read again from the start', async (_, times, rounds) => {
    const shelf = fakeShelf()
    const echo = differing(times)
    await run(shelf, { echo })
    expect(echo.count('nand', THIRD)).toBe(2 * rounds)
    expect(echo.count('get')).toBe(PIECES - 1 + rounds)
    same(shelf)
  })

  test('differs always: the reading stops and nothing of the piece is kept', async () => {
    const shelf = fakeShelf()
    const echo = differing([2, 4, 6, 8, 10])
    await expect(run(shelf, { echo })).rejects.toMatchObject({ code: 'E_FLASHSTATE', message: expect.stringMatching(/does not read the same twice/) })
    expect(echo.count('nand', THIRD)).toBe(6)
    expect(journalOf(shelf)).toHaveLength(3)
    expect(file(shelf).length).toBe(entryOf(THIRD).header)
  })

  test.each<[string, number[], number[]]>([
    ['one of the two', [], [page]],
    ['both, in any order', [2 * page], [2 * page, page]],
  ])('gives error places in %s reading: they are joined', async (_, first, second) => {
    const shelf = fakeShelf()
    const echo = softEcho(backup)
    let seen = 0
    const { offset } = backup.manifest.parts.find((entry) => partPath(entry) === UBI)!
    echo.reading = (command, data, ecc) =>
      command.path === UBI ? { data, ecc: (++seen === 1 ? first : second).map((at) => offset + at) } : { data, ecc }
    const sealed = await run(shelf, { echo })
    const wanted = structuredClone(backup)
    wanted.manifest.parts.find((entry) => partPath(entry) === UBI)!.ecc = [...new Set([...first, ...second])].sort((a, b) => a - b).map((at) => offset + at)
    expect(sealed.expected.manifest).toEqual(wanted.manifest)
    same(shelf, fileOf(wanted))
  })

  test('gives an error place in a round that is thrown away: it is kept', async () => {
    const shelf = fakeShelf()
    const echo = softEcho(backup)
    const { offset } = backup.manifest.parts.find((entry) => partPath(entry) === UBI)!
    let seen = 0
    echo.reading = (command, data, ecc) => {
      if (command.path !== UBI) return { data, ecc }
      seen += 1
      return { data: seen === 2 ? altered(data) : data, ecc: seen === 1 ? [offset + page] : [] }
    }
    const sealed = await run(shelf, { echo })
    expect(echo.count('nand', UBI)).toBe(4)
    expect(sealed.expected.manifest).toEqual(changed(backup, UBI, { ecc: [offset + page] }).manifest)
  })

  test('gives an error place when asked about a kept piece and then another hash: it is kept', async () => {
    const shelf = await begun()
    const echo = softEcho(backup)
    let seen = 0
    echo.reading = (command, data, ecc) => {
      if (command.path !== THIRD) return { data, ecc }
      seen += 1
      return { data: seen === 1 ? altered(data) : data, ecc: seen === 1 ? [page] : [] }
    }
    const sealed = await run(shelf, { echo })
    expect(echo.count('nand', THIRD)).toBe(3)
    expect(sealed.expected.manifest).toEqual(changed(backup, THIRD, { ecc: [page] }).manifest)
  })

  test('answers with another hash once for a piece of a finished file: what that file says about it is kept', async () => {
    const known = changed(backup, THIRD, { ecc: [page] })
    const shelf = await complete(known)
    const before = file(shelf).slice()
    const echo = softEcho(backup)
    let seen = 0
    echo.reading = (command, data, ecc) => ({ data: command.path === THIRD && ++seen === 1 ? altered(data) : data, ecc })
    const { former, sealed } = await resume(shelf, { boot: OTHER_BOOT, echo })
    expect(echo.count('nand', THIRD)).toBe(3)
    expect(former).toEqual(unit)
    expect(sealed.expected.manifest).toEqual(known.manifest)
    same(shelf, before)
  })

  test.each<[string, number]>([
    ['inside a page', 1],
    ['behind the piece', rules.limits.nandChunk],
  ])('gives an error place %s: the answer is refused and not noted', async (_, at) => {
    const shelf = fakeShelf()
    const echo = softEcho(backup)
    echo.reading = (command, data, ecc) => ({ data, ecc: command.path === FIRST ? [at] : ecc })
    await expect(run(shelf, { echo })).rejects.toMatchObject({ code: 'E_HASH' })
    expect(journalOf(shelf)).toHaveLength(1)
    expect(echo.count('get')).toBe(0)
  })
})

describe('the release files', () => {
  const withFile = (role: string, data: Bytes): Signature => ({ ...signature, files: new Map(signature.files).set(role, data) })

  test.each<[string, string, (data: Bytes) => Bytes]>([
    ['other bytes', 'flasher', altered],
    ['a byte more', 'flasher', (data) => concat(data, Uint8Array.of(0))],
    ['a byte less', 'uboot_a', (data) => data.slice(0, -1)],
  ])('with %s are refused', async (_, role, change) => {
    const shelf = fakeShelf()
    const signed = withFile(role, change(signature.files.get(role) as Bytes))
    await expect(run(shelf, { signed })).rejects.toMatchObject({ code: 'E_RELEASE', message: expect.stringContaining(role) })
    await run(shelf)
    same(shelf)
  })
})

describe('the access files', () => {
  test.each(['before', 'during', 'after'])('may come %s the reading', async (when) => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const echo = softEcho(backup)
    let bring = (): void => {}
    const coming = new Promise<AccessFiles>((resolve) => {
      bring = () => resolve(unit)
    })
    if (when === 'before') bring()
    let seen = 0
    echo.before = () => {
      if (when === 'during' && ++seen === 10) bring()
    }
    const reading = read(shelf, { vault, echo })
    if (when === 'after') await reading.then(bring)
    const [done, files] = await Promise.all([reading, coming])
    await done.seal(files)
    same(shelf)
    vault.drop()
  })

  test('that change at the end write only the tail again and void the older result', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const reading = await read(shelf, { vault })
    const profile = (ssid: string): AccessFiles => ({
      ...unit,
      'access/wpa_supplicant.conf': utf8(`ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\nssid=${ssid}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=${'0'.repeat(64)}\n}\n`),
    })
    let previous = await reading.seal(unit)
    for (const files of [profile('ab'.repeat(32)), profile('cd'), unitFiles(3)]) {
      const from = shelf.log.length
      const sealed = await reading.seal(files)
      expect(shelf.locked.size).toBe(0)
      same(shelf, fileOf(backup, signature, files))
      const written = shelf.log.slice(from).filter((operation) => operation.kind === 'write')
      expect(written).toHaveLength(1)
      expect(written[0]!.at).toBe(entries().tail)
      expect(previous.stale()).toBe(true)
      expect(sealed.stale()).toBe(false)
      expect(sealed.expected.unit).toEqual(files)
      await vault.check(sealed.expected)
      previous = sealed
    }
    vault.drop()
  })

  test('that change while the tail is written are written in their order', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const reading = await read(shelf, { vault })
    const [first, second] = await Promise.all([reading.seal(unit), reading.seal(unitFiles(3))])
    expect(first.stale()).toBe(true)
    expect(second.stale()).toBe(false)
    same(shelf, fileOf(backup, signature, unitFiles(3)))
    vault.drop()
  })

  test('that are not from this installer change nothing, and the next ones are taken', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const reading = await read(shelf, { vault })
    const sealed = await reading.seal(unit)
    await expect(reading.seal({ ...unit, 'access/wlan-mac': utf8('none\n') })).rejects.toMatchObject({ code: 'E_BACKUP' })
    expect(sealed.stale()).toBe(true)
    same(shelf)
    await reading.seal(unitFiles(3))
    same(shelf, fileOf(backup, signature, unitFiles(3)))
    vault.drop()
  })
})

describe('what is handed in', () => {
  test('as access files is copied at the call', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const reading = await read(shelf, { vault })
    const given = unitFiles(3)
    const sealing = reading.seal(given)
    given.login.fill(0)
    given['host.pub'] = utf8('x')
    expect((await sealing).expected.unit).toEqual(unitFiles(3))
    same(shelf, fileOf(backup, signature, unitFiles(3)))
    vault.drop()
  })

  test('as the signed release is copied at the call', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const signed = { json: new Uint8Array(signature.signed.json), signature: new Uint8Array(signature.signed.signature) }
    const reading = read(shelf, { vault, signed: { ...signature, signed } })
    signed.json.fill(0)
    signed.signature.fill(0)
    signed.json = new Uint8Array(1)
    signed.signature = new Uint8Array(1)
    const sealed = await (await reading).seal(unit)
    expect(sealed.expected.signed).toEqual(signature.signed)
    same(shelf)
    vault.drop()
  })
})

describe('the journal that is larger than any reading writes', () => {
  test('is not loaded: the reading begins from nothing', async () => {
    const shelf = await begun()
    const reading = journalOf(shelf)[0].reading
    const journal = shelf.bytes('journal')
    const large = new Uint8Array(JOURNAL_LIMIT + 1)
    large.set(journal)
    setJournal(shelf, large)
    expect((await again(shelf)).count('get')).toBe(PIECES)
    expect(journalOf(shelf)[0].reading).not.toBe(reading)
    expect(shelf.bytes('journal').length).toBe(journal.length)
    same(shelf)
  })
})

describe('the storage that is lost or wrong', () => {
  test('stops the reading when it is deleted before the file is closed', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const reading = await read(shelf, { vault })
    shelf.files.clear()
    await expect(reading.seal(unit)).rejects.toMatchObject({ code: 'E_DISK', message: expect.stringMatching(/deleted/) })
    vault.drop()
  })

  test.each<[string, (shelf: FakeShelf) => void, RegExp]>([
    ['deleted', (shelf) => shelf.files.clear(), /deleted/],
    ['deleted and made anew', (shelf) => shelf.files.set('backup.tar', { data: new Uint8Array(0) }), /was lost/],
  ])('is not filled with a tail alone after it was %s', async (_, lose, message) => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const reading = await read(shelf, { vault })
    await reading.seal(unit)
    lose(shelf)
    await expect(reading.seal(unitFiles(3))).rejects.toMatchObject({ code: 'E_DISK', message: expect.stringMatching(message) })
    expect(file(shelf).length).toBe(0)
    vault.drop()
  })

  test('is noticed when the closed file has another size than what was written', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    let closed = false
    const lying: PrivateVault = {
      ...vault,
      close: async () => {
        await vault.close()
        closed = true
      },
      size: async () => (await vault.size()) - (closed ? 512 : 0),
    }
    const reading = await read(shelf, { vault: lying })
    await expect(reading.seal(unit)).rejects.toMatchObject({ code: 'E_DISK', message: expect.stringMatching(/another size/) })
    vault.drop()
  })
})

describe('late answers', () => {
  test.each<[string, number]>([
    ['nand', 3],
    ['get', 2],
  ])('to %s of a replaced reading are neither written nor counted', async (name, nth) => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const slow = softEcho(backup)
    const hold = holdAt(slow, name, nth)
    const counted: number[] = []
    const old = read(shelf, { vault, echo: slow, progress: (done) => counted.push(done) })
    old.catch(() => {})
    await hold.reached
    const next = await read(shelf, { vault })
    const sealed = await next.seal(unit)
    const writes = shelf.log.length
    const before = counted.length
    const asked = slow.asked.length
    hold.release()
    await expect(old).rejects.toMatchObject({ code: 'E_SESSION' })
    expect(shelf.log.length).toBe(writes)
    expect(counted.length).toBe(before)
    expect(slow.asked.length).toBe(asked)
    expect(sealed.stale()).toBe(false)
    same(shelf)
    vault.drop()
  })

  test('void the results of the reading that was replaced', async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const first = await (await read(shelf, { vault })).seal(unit)
    expect(first.stale()).toBe(false)
    await read(shelf, { vault })
    expect(first.stale()).toBe(true)
    vault.drop()
  })

  test.each<[string, (vault: PrivateVault) => unknown]>([
    ['closed', (vault) => vault.drop()],
    ['deleted', (vault) => vault.remove().catch(() => {})],
  ])('after the storage was %s change nothing and ask the Echo nothing more', async (_, end) => {
    for (const [name, nth] of [['nand', 5], ['get', 2]] as const) {
      const shelf = fakeShelf()
      const vault = newVault(shelf)
      const slow = softEcho(backup)
      const hold = holdAt(slow, name, nth)
      const counted: number[] = []
      const old = read(shelf, { vault, echo: slow, progress: (done) => counted.push(done) })
      old.catch(() => {})
      await hold.reached
      await end(vault)
      const writes = shelf.log.length
      const before = counted.length
      const asked = slow.asked.length
      hold.release()
      await expect(old).rejects.toMatchObject({ code: 'E_DISK' })
      expect(shelf.log.length).toBe(writes)
      expect(counted.length).toBe(before)
      expect(slow.asked.length).toBe(asked)
      await run(shelf)
      same(shelf)
    }
  })

  test('are not asked for when the storage is closed while the progress is shown', async () => {
    const large = backupOf(table(16), 7000, wideRules)
    const signed = signedRelease('0.0-test', 100, undefined, wideRules)
    const moments: ((echo: SoftEcho) => boolean)[] = [
      () => true,
      (echo) => echo.asked.at(-1)?.words[3] === String(plan.limits.getChunk),
    ]
    for (const moment of moments) {
      const vault = newVault(fakeShelf(), wideRules)
      const echo = softEcho(large)
      let asked = -1
      const progress = (): void => {
        if (asked >= 0 || !moment(echo)) return
        vault.drop()
        asked = echo.asked.length
      }
      const reading = capture({ rules: wideRules, od: echo.od, boot: BOOT, vault, signed: signed.signed, open: releaseFiles(signed), progress })
      await expect(reading).rejects.toMatchObject({ code: 'E_DISK' })
      expect(asked).toBeGreaterThan(0)
      expect(echo.asked.length).toBe(asked)
    }
  })

  test.each<[string, (shelf: FakeShelf, vault: PrivateVault) => unknown, string]>([
    ['closed', (_, vault) => vault.drop(), 'E_DISK'],
    ['replaced by a newer reading', (shelf, vault) => read(shelf, { vault, echo: softEcho(backup) }).catch(() => {}), 'E_SESSION'],
  ])('stop the parts of a large piece when the reading is %s', async (_, end, code) => {
    const large = backupOf(table(16), 7000, wideRules)
    const shelf = fakeShelf()
    const vault = newVault(shelf, wideRules)
    const echo = softEcho(large)
    const signed = signedRelease('0.0-test', 100, undefined, wideRules)
    const counted: number[] = []
    let reached = (): void => {}
    const held = new Promise<void>((resolve) => {
      reached = resolve
    })
    const hold = gate()
    echo.before = (command) => {
      if (command.name !== 'get' || command.words[2] !== String(plan.limits.getChunk)) return
      reached()
      return hold.closed
    }
    const old = capture({ rules: wideRules, od: echo.od, boot: BOOT, vault, signed: signed.signed, open: releaseFiles(signed), progress: (done) => counted.push(done) })
    old.catch(() => {})
    await held
    await end(shelf, vault)
    const before = counted.length
    const gets = echo.count('get')
    hold.open()
    await expect(old).rejects.toMatchObject({ code })
    expect(echo.count('get')).toBe(gets)
    expect(counted.length).toBe(before)
    vault.drop()
  })
})

describe('a result', () => {
  const sealedIn = async () => {
    const shelf = fakeShelf()
    const vault = newVault(shelf)
    const sealed = await (await read(shelf, { vault })).seal(unit)
    return { shelf, vault, sealed }
  }

  test('stays good after the files are closed', async () => {
    const { vault, sealed } = await sealedIn()
    await vault.close()
    expect(sealed.stale()).toBe(false)
    vault.drop()
  })

  test.each<[string, (vault: PrivateVault) => unknown]>([
    ['closed', (vault) => vault.drop()],
    ['deleted', (vault) => vault.remove()],
    ['found to have failed', (vault) => vault.read(0, 1).catch(() => {})],
  ])('is stale once the storage was %s', async (_, end) => {
    const { vault, sealed } = await sealedIn()
    expect(sealed.stale()).toBe(false)
    await end(vault)
    expect(sealed.stale()).toBe(true)
    vault.drop()
  })
})

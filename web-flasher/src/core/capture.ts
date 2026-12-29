import type { AccessFiles } from './access'
import { archiveTail, frame, layout, type Entry, type Expected, type Signed } from './archive'
import { expectedParts, geometry } from './backup'
import { concat, equal, hasher, hex, nonce, sha, text, utf8, type Bytes } from './bytes'
import type { Manifest, Part } from './journal'
import type { Od1 } from './od1'
import type { Plan } from './plan'
import { openRelease, ROLES, type Item } from './release'
import type { Source } from './store'
import { Stop } from './stop'

export interface Vault {
  open(): Promise<void>
  read(offset: number, length: number): Promise<Bytes>
  write(offset: number, data: Bytes): Promise<void>
  flush(): Promise<void>
  journal(): Promise<Bytes>
  append(line: Bytes): Promise<void>
  resize(name: 'backup' | 'journal', length: number): Promise<void>
  close(): Promise<void>
  size(): Promise<number>
  former(longerThan: number): Promise<Former | null>
  epoch(): number
}

export interface Former {
  manifest: Manifest
  json: Bytes
  unit: AccessFiles
}

export interface Input {
  rules: Plan
  od: Pick<Od1, 'mtds' | 'nand' | 'get' | 'remove'>
  boot: string
  vault: Vault
  signed: Signed
  open: (role: string) => Promise<Source>
  progress?: (done: number, total: number) => void
}

export interface Sealed {
  reading: string
  boot: string
  size: number
  expected: Expected
  stale(): boolean
}

export interface Reading {
  number: string
  former: AccessFiles | null
  seal(unit: AccessFiles): Promise<Sealed>
}

export interface Head {
  version: 1
  reading: string
  mtds: Manifest['mtds']
  release: string
}

export type Note = Pick<Part, 'mtd' | 'index' | 'sha256' | 'ecc' | 'boot'>

type Wanted = ReturnType<typeof expectedParts>[number]

type Held = Pick<Part, 'sha256' | 'ecc' | 'boot'>

const CHUNK = 'chunk'
const BLOCK = 4194304
const ROUNDS = 3
const CHECK = 8
const BOOT_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/

const suffix = (body: Uint8Array): Bytes => utf8(` ${sha(body).slice(0, CHECK)}`)

export const journalLine = (entry: Head | Note): Bytes => {
  const body = utf8(JSON.stringify(entry))
  return concat(body, suffix(body), utf8('\n'))
}

export const readJournal = (data: Uint8Array): { entries: unknown[]; length: number } => {
  const entries: unknown[] = []
  let length = 0
  for (let end = data.indexOf(10); end >= 0; end = data.indexOf(10, length)) {
    const row = data.subarray(length, end)
    const body = row.subarray(0, Math.max(0, row.length - CHECK - 1))
    if (!equal(row.subarray(body.length), suffix(body))) break
    try {
      entries.push(JSON.parse(text(body)))
    } catch {
      break
    }
    length = end + 1
  }
  return { entries, length }
}

const continued = (head: Partial<Head> | null | undefined, mtds: Manifest['mtds'], release: string): string | null => {
  const reading = head?.reading
  return typeof reading === 'string' && JSON.stringify(head) === JSON.stringify({ version: 1, reading, mtds, release }) ? reading : null
}

const placed = (rules: Plan, { offset, length }: Wanted, ecc: unknown): boolean =>
  Array.isArray(ecc) && ecc.every((at) => Number.isSafeInteger(at) && at % rules.limits.page === 0 && at >= offset && at < offset + length)

const places = (ecc: number[]): number[] => [...new Set(ecc)].sort((a, b) => a - b)

const usable = (rules: Plan, want: Wanted, held: Held | null | undefined): held is Held =>
  typeof held?.boot === 'string' && BOOT_ID.test(held.boot) && placed(rules, want, held.ecc)

const says = (note: Note | undefined, { sha256, ecc, boot }: Held): boolean =>
  note?.sha256 === sha256 && note.boot === boot && JSON.stringify(note.ecc) === JSON.stringify(ecc)

const owners = new WeakMap<Vault, object>()

export const capture = async ({ rules, od, boot, vault, signed, open, progress }: Input): Promise<Reading> => {
  const taken: Signed = { json: new Uint8Array(signed.json), signature: new Uint8Array(signed.signature) }
  const release = openRelease(rules, taken.json, taken.signature)
  const owner = {}
  owners.set(vault, owner)
  const epoch = vault.epoch()
  const current = (): boolean => owners.get(vault) === owner && vault.epoch() === epoch
  const sound = (): void => {
    if (vault.epoch() !== epoch) throw new Stop('E_DISK', 'The storage of the browser was closed or has failed.')
    if (!current()) throw new Stop('E_SESSION', 'A newer reading of the Echo has taken over.')
  }
  const late = async <T>(answer: Promise<T>): Promise<T> => {
    const value = await answer
    sound()
    return value
  }

  const mtds = geometry(await late(od.mtds()), rules)
  const fixed = layout(rules, mtds, release, taken.json.length, taken.signature.length)
  const before = await late(vault.former(fixed.tail))
  const former = before && JSON.stringify(before.manifest.mtds) === JSON.stringify(mtds) && equal(before.json, taken.json) ? before : null
  await late(vault.open())
  const entryOf = (name: string): Entry => fixed.entries.find((entry) => entry.name === name) as Entry
  const total = fixed.entries.reduce((sum, entry) => sum + entry.size, 0)
  let done = 0
  const report = (more = 0): void => {
    sound()
    progress?.(done + more, total)
    sound()
  }

  const releaseSum = sha(taken.json)
  const journal = readJournal(await late(vault.journal()))
  const [head, ...rows] = journal.entries
  let reading = continued(head as Partial<Head> | null | undefined, mtds, releaseSum)
  const notes = new Map<string, Note>()
  if (reading === null) {
    reading = nonce()
    await late(vault.resize('journal', 0))
    await late(vault.append(journalLine({ version: 1, reading, mtds, release: releaseSum })))
  } else {
    await late(vault.resize('journal', journal.length))
    for (const row of rows as (Note | null)[]) notes.set(`${row?.mtd}/${row?.index}`, row as Note)
  }

  const scanned = async (want: Wanted, errors: number[]) => {
    const answer = await late(od.nand(want.mtd, want.offset, want.length))
    if (!placed(rules, want, answer.ecc)) throw new Stop('E_HASH', 'The Echo sent a damaged answer.')
    errors.push(...answer.ecc)
    return answer
  }

  const readTwice = async (want: Wanted, size: number, errors: number[]): Promise<{ data: Bytes; sha256: string }> => {
    for (let round = 1; round <= ROUNDS; round++) {
      const first = await scanned(want, errors)
      const data = await late(od.get(CHUNK, size, first.sha256, report))
      const second = await scanned(want, errors)
      if (second.sha256 === first.sha256) return { data, sha256: first.sha256 }
    }
    throw new Stop('E_FLASHSTATE', 'The memory of the Echo does not read the same twice.')
  }

  const note = (want: Wanted, held: Held): Promise<void> =>
    late(vault.append(journalLine({ mtd: want.mtd, index: want.index, ...held })))

  const joined = (sources: Held[], sha256: string, errors: number[]): Held => {
    const matching = sources.filter((source) => source.sha256 === sha256)
    return { sha256, ecc: places([...matching.flatMap((source) => source.ecc), ...errors]), boot: matching[0]?.boot ?? boot }
  }

  const kept = async (entry: Entry, want: Wanted, sources: Held[], line: Note | undefined, errors: number[]): Promise<Held | null> => {
    const sha256 = sha(await late(vault.read(entry.data, entry.size)))
    if (!sources.some((source) => source.sha256 === sha256)) return null
    if ((await scanned(want, errors)).sha256 !== sha256) return null
    await late(vault.write(entry.header, frame(entry.name, entry.size).header))
    await late(vault.flush())
    const held = joined(sources, sha256, errors)
    if (!says(line, held)) await note(want, held)
    return held
  }

  const fresh = async (entry: Entry, want: Wanted, sources: Held[], errors: number[]): Promise<Held> => {
    const { data, sha256 } = await readTwice(want, entry.size, errors)
    const around = frame(entry.name, entry.size)
    await late(vault.write(entry.header, concat(around.header, data, around.padding)))
    await late(vault.flush())
    const held = joined(sources, sha256, errors)
    await note(want, held)
    return held
  }

  report()
  const parts: Part[] = []
  for (const [i, want] of expectedParts(mtds, rules).entries()) {
    const entry = fixed.entries[i] as Entry
    const line = notes.get(`${want.mtd}/${want.index}`)
    const sources = [former?.manifest.parts[i], line].filter((source) => usable(rules, want, source))
    const errors: number[] = []
    const held = (sources.length > 0 ? await kept(entry, want, sources, line, errors) : null) ?? (await fresh(entry, want, sources, errors))
    parts.push({ ...want, bytes: entry.size, ...held })
    done += entry.size
    report()
  }
  await late(od.remove(CHUNK))

  for (const role of ROLES) {
    const entry = entryOf(`release/${role}`)
    const item = release.files.find((file) => file.role === role) as Item
    const wrong = (): Stop => new Stop('E_RELEASE', `The ${role} file of the release is not the one of the signed list.`)
    const source = await late(open(role))
    if (source.size !== item.bytes) throw wrong()
    const around = frame(entry.name, entry.size)
    const hash = hasher()
    await late(vault.write(entry.header, around.header))
    for (let at = 0; at < item.bytes; at += BLOCK) {
      const block = await late(source.read(at, Math.min(BLOCK, item.bytes - at)))
      hash.update(block)
      await late(vault.write(entry.data + at, block))
      report(at + block.length)
    }
    await late(vault.write(entry.data + item.bytes, around.padding))
    if (hex(hash.digest()) !== item.sha256) throw wrong()
    done += entry.size
    report()
  }
  for (const [name, data] of [['release.json', taken.json], ['release.sig', taken.signature]] as const) {
    const entry = entryOf(name)
    const around = frame(name, data.length)
    await late(vault.write(entry.header, concat(around.header, data, around.padding)))
    done += entry.size
    report()
  }
  await late(vault.flush())

  const manifest: Manifest = { version: 1, mtds, parts, complete: true }
  const number = reading
  let latest = 0
  let queue: Promise<unknown> = Promise.resolve()
  return {
    number,
    former: former && parts.every((part, i) => part.sha256 === former.manifest.parts[i]?.sha256) ? former.unit : null,
    seal: (unit) => {
      const turn = ++latest
      const files = structuredClone(unit)
      const sealing = queue.then(async (): Promise<Sealed> => {
        const expected: Expected = structuredClone({ manifest, signed: taken, unit: files })
        const tail = archiveTail(rules, expected.manifest, expected.signed, expected.unit)
        const size = fixed.tail + tail.length
        if ((await late(vault.size())) < fixed.tail) throw new Stop('E_DISK', 'The storage of the browser was lost.')
        await late(vault.open())
        await late(vault.write(fixed.tail, tail))
        await late(vault.resize('backup', size))
        await late(vault.flush())
        await late(vault.close())
        if ((await late(vault.size())) !== size) throw new Stop('E_DISK', 'The file in the storage of the browser has another size than it should.')
        return { reading: number, boot, size, expected, stale: () => turn !== latest || !current() }
      })
      queue = sealing.catch(() => {})
      return sealing
    },
  }
}

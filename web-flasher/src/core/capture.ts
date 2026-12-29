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

const owners = new WeakMap<Vault, object>()

export const capture = async ({ rules, od, boot, vault, signed, open, progress }: Input): Promise<Reading> => {
  const release = openRelease(rules, signed.json, signed.signature)
  const owner = {}
  owners.set(vault, owner)
  const current = (): boolean => owners.get(vault) === owner
  const late = async <T>(answer: Promise<T>): Promise<T> => {
    const value = await answer
    if (!current()) throw new Stop('E_SESSION', 'A newer reading of the Echo has taken over.')
    return value
  }

  const mtds = geometry(await late(od.mtds()), rules)
  const fixed = layout(rules, mtds, release, signed.json.length, signed.signature.length)
  const before = await late(vault.former(fixed.tail))
  const former = before && JSON.stringify(before.manifest.mtds) === JSON.stringify(mtds) && equal(before.json, signed.json) ? before.unit : null
  await late(vault.open())
  const entryOf = (name: string): Entry => fixed.entries.find((entry) => entry.name === name) as Entry
  const total = fixed.entries.reduce((sum, entry) => sum + entry.size, 0)
  let done = 0
  const report = (more = 0): void => {
    if (current()) progress?.(done + more, total)
  }

  const releaseSum = sha(signed.json)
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

  const scanned = async (want: Wanted) => {
    const answer = await late(od.nand(want.mtd, want.offset, want.length))
    if (!placed(rules, want, answer.ecc)) throw new Stop('E_HASH', 'The Echo sent a damaged answer.')
    return answer
  }

  const readTwice = async (want: Wanted, size: number): Promise<Pick<Part, 'sha256' | 'ecc'> & { data: Bytes }> => {
    for (let round = 1; round <= ROUNDS; round++) {
      const first = await scanned(want)
      const data = await late(od.get(CHUNK, size, first.sha256, report))
      const second = await scanned(want)
      if (second.sha256 === first.sha256) return { data, sha256: first.sha256, ecc: places([...first.ecc, ...second.ecc]) }
    }
    throw new Stop('E_FLASHSTATE', 'The memory of the Echo does not read the same twice.')
  }

  const usable = (want: Wanted, note: Note): boolean => typeof note.boot === 'string' && placed(rules, want, note.ecc)

  const kept = async (entry: Entry, want: Wanted, note: Note): Promise<Held | null> => {
    const { sha256 } = note
    if (sha(await late(vault.read(entry.data, entry.size))) !== sha256) return null
    const answer = await scanned(want)
    if (answer.sha256 !== sha256) return null
    await late(vault.write(entry.header, frame(entry.name, entry.size).header))
    await late(vault.flush())
    const noted = places(note.ecc)
    const ecc = places([...noted, ...answer.ecc])
    if (ecc.length > noted.length) await late(vault.append(journalLine({ mtd: want.mtd, index: want.index, sha256, ecc, boot: note.boot })))
    return { sha256, ecc, boot: note.boot }
  }

  const fresh = async (entry: Entry, want: Wanted): Promise<Held> => {
    const { data, sha256, ecc } = await readTwice(want, entry.size)
    const around = frame(entry.name, entry.size)
    await late(vault.write(entry.header, concat(around.header, data, around.padding)))
    await late(vault.flush())
    await late(vault.append(journalLine({ mtd: want.mtd, index: want.index, sha256, ecc, boot })))
    return { sha256, ecc, boot }
  }

  report()
  const parts: Part[] = []
  for (const [i, want] of expectedParts(mtds, rules).entries()) {
    const entry = fixed.entries[i] as Entry
    const note = notes.get(`${want.mtd}/${want.index}`)
    const held = (note && usable(want, note) ? await kept(entry, want, note) : null) ?? (await fresh(entry, want))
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
  for (const [name, data] of [['release.json', signed.json], ['release.sig', signed.signature]] as const) {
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
    former,
    seal: (unit) => {
      const turn = ++latest
      const sealing = queue.then(async (): Promise<Sealed> => {
        const expected: Expected = structuredClone({ manifest, signed, unit })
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

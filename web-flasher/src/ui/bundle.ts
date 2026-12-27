import { hasher, hex, text } from '../core/bytes'
import { parseSums } from '../core/package'
import { Stop } from '../core/stop'
import { readAll, type Source } from '../core/store'

export interface Entry {
  path: string
  source: Source
}

export interface Found {
  role: string
  path: string
  source: Source
}

export interface Listing {
  path: string
  sha256: string
  sums: Map<string, string>
}

export interface Bundle {
  all: Map<string, Entry>
  found: Found[]
  versions: string[]
  pair: boolean | null
  set: Listing | null
  skipped: number
  problems: string[]
}

const FLASHER = 'opendot-usb-flasher.itb'
const SET = 'SET.sha256'
const LIST_BYTES = 4194304
const MOST = 5000
const TOO_MANY = `This folder holds more than ${MOST} files and folders. Choose the folder of the release itself.`
const SINGLES = ['uboot.fit', 'uboot']

const nameOf = (path: string): string => path.slice(path.lastIndexOf('/') + 1)
const folderOf = (path: string): string => path.slice(0, path.lastIndexOf('/') + 1)

export const digestOf = async (source: Source): Promise<string> => {
  const hash = hasher()
  for (let at = 0; at < source.size; at += 4194304) hash.update(await source.read(at, Math.min(4194304, source.size - at)))
  return hex(hash.digest())
}

const readText = async (source: Source): Promise<string | null> => {
  if (source.size > LIST_BYTES) return null
  try {
    return text(await readAll(source))
  } catch {
    return null
  }
}

export const parseSet = (list: string): Map<string, string> | null => {
  const sums = new Map<string, string>()
  for (const line of list.split('\n')) {
    if (line === '') continue
    const match = /^([0-9a-f]{64}) [ *](?:\.\/)?([^/].*)$/.exec(line)
    if (!match) return null
    const [, sum, path] = match as unknown as [string, string, string]
    if (sums.has(path) || path.split('/').includes('..')) return null
    sums.set(path, sum)
  }
  return sums.size > 0 ? sums : null
}

interface Release {
  path: string
  files: { path: string; role: string }[]
  versions: string[]
}

const releaseAt = async (entry: Entry, all: Map<string, Entry>, problems: string[]): Promise<Release | null> => {
  const list = await readText(entry.source)
  if (list === null) return null
  let versions
  try {
    versions = parseSums(list)
  } catch {
    return null
  }
  const folder = folderOf(entry.path)
  const files = [...versions].flatMap(([version, names]) => [...names.keys()].map((name) => `${version}/${name}`))
  const missing = files.filter((file) => !all.has(folder + file))
  if (missing.length > 0) {
    problems.push(`The release at ${entry.path} is not whole: ${missing.slice(0, 3).join(', ')}${missing.length > 3 ? ' and more' : ''} missing.`)
    return null
  }
  return {
    path: entry.path,
    files: [{ path: entry.path, role: 'package/SHA256SUMS' }, ...files.map((file) => ({ path: folder + file, role: `package/${file}` }))],
    versions: [...versions.keys()].sort(),
  }
}

export const readBundle = async (entries: Entry[]): Promise<Bundle> => {
  if (entries.length > MOST) {
    return { all: new Map(), found: [], versions: [], pair: null, set: null, skipped: 0, problems: [TOO_MANY] }
  }
  const all = new Map(entries.map((entry) => [entry.path, entry]))
  const named = (name: string): Entry[] => entries.filter((entry) => nameOf(entry.path) === name)
  const problems: string[] = []
  const found: Found[] = []
  const add = (role: string, path: string): void => {
    found.push({ role, path, source: (all.get(path) as Entry).source })
  }
  const only = (list: Entry[], what: string): Entry | null => {
    if (list.length > 1) problems.push(`${what} is in this folder ${list.length} times. Choose a folder with only one, or choose the file on its own below.`)
    return list.length === 1 ? (list[0] as Entry) : null
  }

  const releases: Release[] = []
  for (const entry of named('SHA256SUMS')) {
    const release = await releaseAt(entry, all, problems)
    if (release) releases.push(release)
  }
  if (releases.length > 1) problems.push('This folder holds more than one release. Choose the folder of one release.')
  const release = releases.length === 1 ? (releases[0] as Release) : null
  for (const file of release?.files ?? []) add(file.role, file.path)

  const lists: Entry[] = []
  for (const entry of named('approved')) {
    if ((await readText(entry.source))?.startsWith('opendot-ota-approved ')) lists.push(entry)
  }
  const approved = only(lists, 'The signed list of approved builds')
  if (approved) add('approved', approved.path)

  const flasher = only(named(FLASHER), 'The flasher image')
  if (flasher) add('flasher', flasher.path)

  const [first, second] = ['uboot_a.fit', 'uboot_b.fit'].map(named) as [Entry[], Entry[]]
  const singles = SINGLES.flatMap(named)
  let pair: boolean | null = null
  if (first.length + second.length > 0) {
    if (first.length !== second.length) problems.push('Only one half of the stamped U-Boot pair is in this folder. Both uboot_a.fit and uboot_b.fit are needed.')
    else {
      const a = only(first, 'uboot_a.fit')
      const b = only(second, 'uboot_b.fit')
      if (a && b) {
        pair = true
        add('uboot_a', a.path)
        add('uboot_b', b.path)
      }
    }
  } else {
    const single = only(singles, 'The U-Boot file')
    if (single) {
      pair = false
      add('uboot', single.path)
    }
  }

  let set: Listing | null = null
  const setFile = only(named(SET), SET)
  if (setFile) {
    const list = await readText(setFile.source)
    const sums = list === null ? null : parseSet(list)
    if (sums) set = { path: setFile.path, sha256: await digestOf(setFile.source), sums }
    else problems.push('SET.sha256 cannot be read, so the set cannot be checked.')
  }
  const used = found.length + (set ? 1 : 0)
  return { all, found, versions: release?.versions ?? [], pair, set, skipped: entries.length - used, problems }
}

export interface SetCheck {
  ok: boolean
  text: string
  sums: Record<string, string>
}

export const checkSet = async (bundle: Bundle, paper: string): Promise<SetCheck> => {
  const refused = (reason: string): SetCheck => ({ ok: false, text: reason, sums: {} })
  const { set } = bundle
  if (!set) return refused('This folder has no SET.sha256.')
  if (paper.trim().toLowerCase() !== set.sha256) return refused('SET.sha256 does not have this SHA-256. Do not use this set until you know why.')
  if (bundle.problems.length > 0) return refused('This set is not whole or not clear. See the list of problems above.')
  const roles = bundle.found.map(({ role }) => role)
  const missing = ['package/SHA256SUMS', 'approved', ...(bundle.pair ? ['uboot_a', 'uboot_b'] : ['uboot'])].find((role) => !roles.includes(role))
  if (missing) return refused(`This set has no usable file for "${missing}".`)
  const folder = folderOf(set.path)
  const sums: Record<string, string> = {}
  for (const { path, role } of bundle.found) {
    const wanted = path.startsWith(folder) ? set.sums.get(path.slice(folder.length)) : undefined
    if (wanted === undefined) return refused(`${path} is not in the list of the set.`)
    sums[role] = wanted
  }
  for (const [name, wanted] of set.sums) {
    const entry = bundle.all.get(folder + name)
    if (!entry) return refused(`${name} is in the list of the set, but not in this folder. Copy the set again.`)
    if ((await digestOf(entry.source)) !== wanted) return refused(`${name} does not match the list of the set. Copy the set again.`)
  }
  return { ok: true, text: `All ${set.sums.size} files of the set match its list.`, sums }
}

export const comparison = (): { drop: () => void; run: (bundle: Bundle, paper: string, done: (result: SetCheck) => void) => Promise<void> } => {
  let turn = 0
  return {
    drop: () => {
      turn += 1
    },
    run: async (bundle, paper, done) => {
      turn += 1
      const own = turn
      const result = await checkSet(bundle, paper).catch((): SetCheck => ({ ok: false, text: 'A file of the set could not be read. Choose the folder again.', sums: {} }))
      if (own === turn) done(result)
    },
  }
}

interface DropEntry {
  isFile: boolean
  isDirectory: boolean
  fullPath: string
  file?(done: (file: File) => void, failed: (error: unknown) => void): void
  createReader?(): { readEntries(done: (entries: DropEntry[]) => void, failed: (error: unknown) => void): void }
}

export const droppedFiles = async (roots: DropEntry[]): Promise<{ path: string; file: File }[]> => {
  const files: { path: string; file: File }[] = []
  const queue: DropEntry[] = []
  let count = 0
  const add = (part: DropEntry[]): void => {
    count += part.length
    if (count > MOST) throw new Stop('E_PACKAGE', TOO_MANY)
    queue.push(...part)
  }
  add(roots)
  for (let entry = queue.shift(); entry; entry = queue.shift()) {
    const now = entry
    if (now.isFile && now.file) {
      const file = await new Promise<File>((done, failed) => now.file?.(done, failed))
      files.push({ path: now.fullPath.replace(/^\//, ''), file })
    } else if (now.isDirectory && now.createReader) {
      const reader = now.createReader()
      for (;;) {
        const part = await new Promise<DropEntry[]>((done, failed) => reader.readEntries(done, failed))
        if (part.length === 0) break
        add(part)
      }
    }
  }
  return files
}

export const entriesOf = (transfer: DataTransfer): DropEntry[] =>
  [...transfer.items].flatMap((item) => {
    const entry = item.kind === 'file' ? (item.webkitGetAsEntry() as unknown as DropEntry | null) : null
    return entry ? [entry] : []
  })

import { hex, hasher, padded, sha, type Bytes } from './bytes'
import { Stop } from './stop'

export interface Source {
  size: number
  read(offset: number, length: number): Promise<Bytes>
}

export interface Writer {
  write(data: Uint8Array): Promise<void>
  close(): Promise<void>
}

export interface Store {
  label: string
  open(path: string): Promise<Source | null>
  create(path: string): Promise<Writer>
  remove(path: string): Promise<void>
}

const BLOCK = 4194304

export const READ_LIMIT = 33554432

export const readAll = async (source: Source, limit = READ_LIMIT): Promise<Bytes> => {
  if (source.size > limit) throw new Stop('E_SIZE', 'A file is larger than expected.')
  return source.read(0, source.size)
}

export const load = async (store: Store, path: string, limit?: number): Promise<Bytes> => {
  const source = await store.open(path)
  if (!source) throw new Stop('E_FILE', `${path} is missing in the session folder.`)
  return readAll(source, limit)
}

export const save = async (store: Store, path: string, data: Uint8Array): Promise<void> => {
  const writer = await store.create(path)
  await writer.write(data)
  await writer.close()
}

export interface Digest {
  bytes: number
  sha256: string
  full: string
}

export const digestSource = async (
  source: Source,
  capacity = 0,
  progress?: (done: number) => void,
): Promise<Digest> => {
  const hash = hasher()
  for (let at = 0; at < source.size; at += BLOCK) {
    const data = await source.read(at, Math.min(BLOCK, source.size - at))
    hash.update(data)
    progress?.(at + data.length)
  }
  const sha256 = hex(hash.clone().digest())
  let rest = capacity - source.size
  const blank = padded(Math.min(BLOCK, Math.max(rest, 0)))
  while (rest > 0) {
    const part = blank.subarray(0, Math.min(blank.length, rest))
    hash.update(part)
    rest -= part.length
  }
  return { bytes: source.size, sha256, full: hex(hash.digest()) }
}

export const prefixDigest = async (source: Source, length: number): Promise<string> =>
  (await digestSource({ size: length, read: (offset, size) => source.read(offset, size) })).sha256

export const copyFile = async (from: Store, to: Store, path: string): Promise<void> => {
  const source = await from.open(path)
  if (!source) throw new Stop('E_FILE', `${path} is missing in the session folder.`)
  const present = await to.open(path)
  if (present && present.size === source.size) {
    const [a, b] = [await digestSource(source), await digestSource(present)]
    if (a.sha256 === b.sha256) return
  }
  const writer = await to.create(path)
  for (let at = 0; at < source.size; at += BLOCK) {
    await writer.write(await source.read(at, Math.min(BLOCK, source.size - at)))
  }
  await writer.close()
}

export const bytesSource = (data: Bytes): Source => ({
  size: data.length,
  read: async (offset, length) => data.slice(offset, offset + length),
})

export class MemoryStore implements Store {
  readonly label = 'memory'
  readonly files = new Map<string, Bytes>()

  async open(path: string): Promise<Source | null> {
    const data = this.files.get(path)
    return data ? bytesSource(data) : null
  }

  async create(path: string): Promise<Writer> {
    const parts: Uint8Array[] = []
    return {
      write: async (data) => {
        parts.push(data.slice())
      },
      close: async () => {
        const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0))
        let at = 0
        for (const part of parts) {
          out.set(part, at)
          at += part.length
        }
        this.files.set(path, out)
      },
    }
  }

  async remove(path: string): Promise<void> {
    this.files.delete(path)
  }
}

const blobSource = (blob: Blob): Source => ({
  size: blob.size,
  read: async (offset, length) => new Uint8Array(await blob.slice(offset, offset + length).arrayBuffer()),
})

export class FolderStore implements Store {
  readonly label: string
  private readonly root: FileSystemDirectoryHandle

  constructor(root: FileSystemDirectoryHandle) {
    this.root = root
    this.label = root.name
  }

  private async parent(path: string, create: boolean): Promise<[FileSystemDirectoryHandle, string]> {
    const parts = path.split('/')
    const name = parts.pop() as string
    let dir = this.root
    for (const part of parts) dir = await dir.getDirectoryHandle(part, { create })
    return [dir, name]
  }

  async open(path: string): Promise<Source | null> {
    try {
      const [dir, name] = await this.parent(path, false)
      return blobSource(await (await dir.getFileHandle(name)).getFile())
    } catch (error) {
      if (error instanceof DOMException && error.name === 'NotFoundError') return null
      throw error
    }
  }

  async create(path: string): Promise<Writer> {
    const [dir, name] = await this.parent(path, true)
    const stream = await (await dir.getFileHandle(name, { create: true })).createWritable()
    return {
      write: (data) => stream.write(new Uint8Array(data)),
      close: () => stream.close(),
    }
  }

  async remove(path: string): Promise<void> {
    try {
      const [dir, name] = await this.parent(path, false)
      await dir.removeEntry(name)
    } catch (error) {
      if (!(error instanceof DOMException && error.name === 'NotFoundError')) throw error
    }
  }
}

export const flatName = (path: string): string => `opendot--${path.replaceAll('/', '--')}`

const JOURNALS = ['session.json', 'backup/manifest.json']

const parseName = (name: string): { path: string; number: number } | null => {
  if (!name.startsWith('opendot--')) return null
  const path = name.slice(9).replace(/ ?\(\d+\)(?=\.[^.]*$|$)/, '').replaceAll('--', '/')
  const numbered = /^(session|backup\/manifest)-(\d{1,9})\.json$/.exec(path)
  return numbered ? { path: `${numbered[1]}.json`, number: Number(numbered[2]) } : { path, number: 0 }
}

export const downloadPath = (file: File): string | undefined => parseName(file.name)?.path

export const isSessionFile = (file: File): boolean => downloadPath(file) === 'session.json'

export const isManifestFile = (file: File): boolean => downloadPath(file) === 'backup/manifest.json'

interface Kept {
  blob: Blob
  sha256: string
  confirmed: boolean
  offered: boolean
}

const PART_DIGEST_LIMIT = 5 * 1024 * 1024

const downloadDigest = async (path: string, file: File): Promise<string> => {
  const source = blobSource(file)
  const subtle = globalThis.crypto?.subtle
  if (!subtle || source.size === 0 || source.size > PART_DIGEST_LIMIT || !/^backup\/mtd\d+\/\d{4}$/.test(path)) {
    return (await digestSource(source)).sha256
  }
  const data = await source.read(0, source.size)
  try {
    return hex(new Uint8Array(await subtle.digest('SHA-256', data)))
  } catch {
    return sha(data)
  }
}

export class DownloadStore implements Store {
  readonly label = 'your downloads folder'
  private readonly blobs = new Map<string, Kept>()
  private readonly offer: (name: string, blob: Blob) => void
  private last = 0

  constructor(offer: (name: string, blob: Blob) => void) {
    this.offer = offer
  }

  async open(path: string): Promise<Source | null> {
    const entry = this.blobs.get(path)
    return entry ? blobSource(entry.blob) : null
  }

  async create(path: string): Promise<Writer> {
    const parts: BlobPart[] = []
    const hash = hasher()
    return {
      write: async (data) => {
        const copy = new Uint8Array(data)
        hash.update(copy)
        parts.push(new Blob([copy]))
      },
      close: async () => {
        const blob = new Blob(parts, { type: 'application/octet-stream' })
        const sha256 = hex(hash.digest())
        if (this.blobs.get(path)?.sha256 === sha256) return
        const offered = !JOURNALS.includes(path)
        this.blobs.set(path, { blob, sha256, confirmed: false, offered })
        if (offered) this.offer(flatName(path), blob)
      },
    }
  }

  async remove(path: string): Promise<void> {
    this.blobs.delete(path)
  }

  seal(): boolean {
    let safe = true
    for (const path of JOURNALS) {
      const entry = this.blobs.get(path)
      if (!entry || entry.confirmed) continue
      safe = false
      entry.offered = true
      this.last++
      this.offer(flatName(path).replace('.json', `-${String(this.last).padStart(4, '0')}.json`), entry.blob)
    }
    return safe
  }

  offerAgain(): void {
    for (const [path, entry] of this.blobs) {
      if (entry.offered && !entry.confirmed && !JOURNALS.includes(path)) this.offer(flatName(path), entry.blob)
    }
    this.seal()
  }

  unconfirmed(): string[] {
    return [...this.blobs].filter(([, entry]) => entry.offered && !entry.confirmed).map(([path]) => path)
  }

  async confirm(files: Iterable<File>, wanted: Map<string, string> = new Map()): Promise<{ accepted: number; refused: string[] }> {
    const groups = new Map<string, { file: File; number: number }[]>()
    for (const file of files) {
      const name = parseName(file.name)
      if (!name) continue
      groups.set(name.path, [...(groups.get(name.path) ?? []), { file, number: name.number }])
      this.last = Math.max(this.last, name.number)
    }
    const refused: string[] = []
    let accepted = 0
    for (const [path, group] of groups) {
      group.sort((a, b) => b.number - a.number || b.file.lastModified - a.file.lastModified)
      const entry = this.blobs.get(path)
      const target = entry?.sha256 ?? wanted.get(path)
      let pick: { file: File; sha256: string } | null = null
      for (const { file } of group) {
        const sha256 = await downloadDigest(path, file)
        if (target === undefined || sha256 === target) {
          pick = { file, sha256 }
          break
        }
      }
      if (!pick) {
        refused.push(path)
        continue
      }
      this.blobs.set(path, { blob: pick.file, sha256: pick.sha256, confirmed: true, offered: true })
      accepted++
    }
    return { accepted, refused }
  }
}

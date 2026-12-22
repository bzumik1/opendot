import { hex, hasher, padded, type Bytes } from './bytes'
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

export const readAll = async (source: Source, limit = 33554432): Promise<Bytes> => {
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

export class DownloadStore implements Store {
  readonly label = 'your downloads folder'
  private readonly blobs = new Map<string, { blob: Blob; sha256: string; confirmed: boolean }>()
  private readonly offer: (name: string, blob: Blob) => void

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
        const journal = path === 'session.json' || path === 'backup/manifest.json'
        this.blobs.set(path, { blob, sha256, confirmed: journal })
        if (!journal) this.offer(flatName(path), blob)
      },
    }
  }

  async remove(path: string): Promise<void> {
    this.blobs.delete(path)
  }

  journal(): void {
    for (const path of ['session.json', 'backup/manifest.json']) {
      const entry = this.blobs.get(path)
      if (entry) this.offer(flatName(path), entry.blob)
    }
  }

  unconfirmed(prefixes: string[]): string[] {
    return [...this.blobs]
      .filter(([path, entry]) => !entry.confirmed && prefixes.some((prefix) => path.startsWith(prefix)))
      .map(([path]) => path)
  }

  async confirm(files: Iterable<File>): Promise<{ accepted: number; refused: string[] }> {
    const refused: string[] = []
    let accepted = 0
    for (const file of files) {
      if (!file.name.startsWith('opendot--')) continue
      const path = file.name.slice(9).replaceAll('--', '/')
      const entry = this.blobs.get(path)
      const { sha256 } = await digestSource(blobSource(file))
      if (entry && entry.sha256 !== sha256) {
        refused.push(path)
        continue
      }
      this.blobs.set(path, { blob: file, sha256, confirmed: true })
      accepted++
    }
    return { accepted, refused }
  }
}

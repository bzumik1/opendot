import { ACCESS_FILES, type AccessFiles } from '../core/access'
import { checkArchive, type Checked, type Expected } from '../core/archive'
import type { Bytes } from '../core/bytes'
import type { Former } from '../core/capture'
import { plan, type Plan } from '../core/plan'
import { Stop } from '../core/stop'
import { digestSource, type Source } from '../core/store'

export interface Handle {
  read(buffer: Uint8Array, options: { at: number }): number
  write(buffer: Uint8Array, options: { at: number }): number
  truncate(size: number): void
  getSize(): number
  flush(): void
  close(): void
}

export interface Shelf {
  open(name: string): Promise<Handle>
  find(name: string): Promise<unknown>
  file(name: string): Promise<Blob>
  remove(name: string): Promise<void>
}

export type Name = 'backup' | 'journal'

export type Request =
  | { op: 'open' | 'journal' | 'flush' | 'close' | 'size' | 'file' | 'delete' }
  | { op: 'read'; offset: number; length: number }
  | { op: 'write'; offset: number; data: Bytes }
  | { op: 'former'; longerThan: number }
  | { op: 'append'; data: Bytes }
  | { op: 'resize'; name: Name; length: number }
  | { op: 'check'; expected: Expected | null }
  | { op: 'digest'; file: Blob }

export type Keeper = (request: Request, progress: (done: number, total: number) => void) => Promise<unknown>

export interface Port {
  postMessage(message: unknown, transfer: Transferable[]): void
  onmessage: ((event: { data: unknown }) => void) | null
}

export const FILES: Record<Name, string> = { backup: 'backup.tar', journal: 'journal' }

const CAUSES: Record<string, string> = {
  QuotaExceededError: 'The storage of the browser is full.',
  NoModificationAllowedError: 'The storage of the browser is in use in another window or tab. If there is none, close the browser and open it again.',
  NotFoundError: 'The storage of the browser was deleted.',
}

const explain = (error: unknown): Stop => {
  if (error instanceof Stop) return error
  const { name } = error as Error
  return new Stop('E_DISK', CAUSES[name] ?? `The storage of the browser failed (${name}).`)
}

const blobSource = (blob: Blob): Source => ({
  size: blob.size,
  read: async (offset, length) => new Uint8Array(await blob.slice(offset, offset + length).arrayBuffer()),
})

const quietly = (work: () => void): void => {
  try {
    work()
  } catch {
    return
  }
}

export const keeper = (shelf: Shelf, rules: Plan): Keeper => {
  let held: Record<Name, Handle> | null = null
  let broken = false

  const open = async (): Promise<void> => {
    if (held) return
    const backup = await shelf.open(FILES.backup)
    try {
      held = { backup, journal: await shelf.open(FILES.journal) }
    } catch (error) {
      quietly(() => backup.close())
      throw error
    }
  }

  const close = async (): Promise<void> => {
    const open = held
    held = null
    if (!open) return
    await shelf.find(FILES.backup)
    try {
      open.backup.close()
    } finally {
      open.journal.close()
    }
  }

  const handles = (): Record<Name, Handle> => {
    if (!held) throw new Stop('E_DISK', 'The storage of the browser is not open.')
    return held
  }

  const changing = async (name: Name): Promise<Handle> => {
    const handle = handles()[name]
    await shelf.find(FILES[name])
    return handle
  }

  const closed = (): void => {
    if (held) throw new Stop('E_DISK', 'The storage of the browser still holds the file.')
  }

  const put = (handle: Handle, data: Bytes, at: number): void => {
    if (handle.write(data, { at }) !== data.length) throw new Stop('E_DISK', 'The storage of the browser is full.')
  }

  const get = (handle: Handle, offset: number, length: number): Bytes => {
    const out = new Uint8Array(length)
    return out.subarray(0, handle.read(out, { at: offset }))
  }

  const member = async (checked: Checked, name: string): Promise<Bytes> => {
    const source = checked.open(name) as Source
    return source.read(0, source.size)
  }

  const former = async (longerThan: number): Promise<Former | null> => {
    try {
      const file = await shelf.file(FILES.backup)
      if (file.size <= longerThan) return null
      const checked = await checkArchive(rules, blobSource(file), null)
      const unit = {} as AccessFiles
      for (const name of ACCESS_FILES) unit[name] = await member(checked, `unit/${name}`)
      return { manifest: checked.manifest, json: await member(checked, 'release.json'), unit }
    } catch {
      return null
    }
  }

  const work: Keeper = async (request, progress) => {
    switch (request.op) {
      case 'open':
        return open()
      case 'read':
        return get(handles().backup, request.offset, request.length)
      case 'write':
        return put(await changing('backup'), request.data, request.offset)
      case 'journal': {
        const { journal } = handles()
        return get(journal, 0, journal.getSize())
      }
      case 'append': {
        const journal = await changing('journal')
        put(journal, request.data, journal.getSize())
        return journal.flush()
      }
      case 'resize': {
        const handle = await changing(request.name)
        handle.truncate(request.length)
        return handle.flush()
      }
      case 'flush':
        return handles().backup.flush()
      case 'close':
        return close()
      case 'size':
        return held ? held.backup.getSize() : (await shelf.file(FILES.backup)).size
      case 'file':
        closed()
        return shelf.file(FILES.backup)
      case 'former':
        return former(request.longerThan)
      case 'check': {
        closed()
        const { size, sha256, manifest, release } = await checkArchive(rules, blobSource(await shelf.file(FILES.backup)), request.expected, progress)
        return { size, sha256, manifest, release }
      }
      case 'digest': {
        const source = blobSource(request.file)
        const { bytes, sha256 } = await digestSource(source, 0, (done) => progress(done, source.size))
        return { size: bytes, sha256 }
      }
      case 'delete':
        await close().catch(() => {})
        await shelf.remove(FILES.backup)
        return shelf.remove(FILES.journal)
    }
  }

  return async (request, progress) => {
    if (broken && request.op !== 'close' && request.op !== 'delete') {
      throw new Stop('E_DISK', 'The storage of the browser failed before. It can only be closed or deleted.')
    }
    try {
      return await work(request, progress)
    } catch (error) {
      if (request.op === 'digest') throw new Stop('E_FILE', 'The file could not be read.')
      broken = true
      throw explain(error)
    }
  }
}

export const serve = (port: Port, keep: Keeper): void => {
  let queue: Promise<void> = Promise.resolve()
  port.onmessage = ({ data }) => {
    const { id, ...request } = data as Request & { id: number }
    queue = queue.then(async () => {
      try {
        const value = await keep(request as Request, (done, total) => port.postMessage({ id, done, total }, []))
        port.postMessage({ id, value }, value instanceof Uint8Array ? [value.buffer] : [])
      } catch (error) {
        const { code, message } = error as Stop
        port.postMessage({ id, code, message }, [])
      }
    })
  }
}

interface SyncFile {
  createSyncAccessHandle(): Promise<Handle>
}

const folder = (): Promise<FileSystemDirectoryHandle> => navigator.storage.getDirectory()

export const privateShelf: Shelf = {
  open: async (name) => ((await (await folder()).getFileHandle(name, { create: true })) as unknown as SyncFile).createSyncAccessHandle(),
  find: async (name) => (await folder()).getFileHandle(name),
  file: async (name) => (await (await folder()).getFileHandle(name)).getFile(),
  remove: async (name) => {
    try {
      await (await folder()).removeEntry(name)
    } catch (error) {
      if ((error as Error).name !== 'NotFoundError') throw error
    }
  },
}

if ('WorkerGlobalScope' in globalThis) serve(globalThis as unknown as Port, keeper(privateShelf, plan))

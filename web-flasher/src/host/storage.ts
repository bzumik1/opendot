import { Stop } from '../core/stop'
import { DownloadStore, FolderStore, type Source, type Store, type Writer } from '../core/store'

const DISK = new Set([
  'NotAllowedError',
  'SecurityError',
  'NoModificationAllowedError',
  'InvalidStateError',
  'NotReadableError',
  'QuotaExceededError',
  'AbortError',
])

const disk = (error: unknown): unknown => {
  if (error instanceof DOMException && DISK.has(error.name)) {
    const text =
      error.name === 'QuotaExceededError'
        ? 'The disk is full. Free some space and try again.'
        : 'The browser lost access to the session folder. Choose the same folder again.'
    return new Stop('E_DISK', text)
  }
  return error
}

const guard = async <T>(work: () => Promise<T>): Promise<T> => {
  try {
    return await work()
  } catch (error) {
    throw disk(error)
  }
}

export class GuardedStore implements Store {
  private readonly inner: Store
  constructor(inner: Store) {
    this.inner = inner
  }

  get label(): string {
    return this.inner.label
  }

  async open(path: string): Promise<Source | null> {
    const source = await guard(() => this.inner.open(path))
    if (!source) return null
    return { size: source.size, read: (offset, length) => guard(() => source.read(offset, length)) }
  }

  async create(path: string): Promise<Writer> {
    const writer = await guard(() => this.inner.create(path))
    return { write: (data) => guard(() => writer.write(data)), close: () => guard(() => writer.close()) }
  }

  remove(path: string): Promise<void> {
    return guard(() => this.inner.remove(path))
  }
}

export interface PickerEnvironment {
  showDirectoryPicker?: (options?: { id?: string; mode?: 'read' | 'readwrite' }) => Promise<FileSystemDirectoryHandle>
}

type Handle = FileSystemDirectoryHandle & {
  queryPermission?(descriptor: { mode: 'readwrite' }): Promise<PermissionState>
  requestPermission?(descriptor: { mode: 'readwrite' }): Promise<PermissionState>
  isSameEntry(other: FileSystemHandle): Promise<boolean>
  resolve(possibleDescendant: FileSystemHandle): Promise<string[] | null>
}

export const pickFolder = async (env: PickerEnvironment, id: string): Promise<FileSystemDirectoryHandle> => {
  if (typeof env.showDirectoryPicker !== 'function') throw new Stop('E_DISK', 'This browser cannot open a folder. Use the downloads option.')
  let handle: Handle
  try {
    handle = (await env.showDirectoryPicker({ id, mode: 'readwrite' })) as Handle
  } catch (error) {
    if (error instanceof DOMException && error.name === 'AbortError') throw new Stop('E_CANCEL', 'No folder was chosen.')
    throw new Stop('E_DISK', 'The browser did not give access to that folder.')
  }
  let state: PermissionState = (await handle.queryPermission?.({ mode: 'readwrite' }).catch(() => 'denied' as const)) ?? 'granted'
  if (state === 'prompt') state = (await handle.requestPermission?.({ mode: 'readwrite' }).catch(() => 'denied' as const)) ?? 'granted'
  if (state !== 'granted') throw new Stop('E_DISK', 'The browser did not allow writing into that folder.')
  return handle
}

export const folderStore = (handle: FileSystemDirectoryHandle): Store => new GuardedStore(new FolderStore(handle))

export const separateFolders = async (first: FileSystemDirectoryHandle, second: FileSystemDirectoryHandle): Promise<void> => {
  const [a, b] = [first as Handle, second as Handle]
  const clash = new Stop('E_COPY', 'The second copy must be in another folder, outside the first one, and best on another disk.')
  try {
    if (await a.isSameEntry(b)) throw clash
    if ((await a.resolve(b)) !== null) throw clash
    if ((await b.resolve(a)) !== null) throw clash
  } catch (error) {
    if (error instanceof Stop) throw error
    throw clash
  }
}

const DOWNLOAD_PAUSE = 250

export const offerDownload = (document: Document, url: { createObjectURL(blob: Blob): string; revokeObjectURL(url: string): void }) =>
  {
    let free = 0
    const save = (name: string, blob: Blob): void => {
      const link = document.createElement('a')
      const target = url.createObjectURL(blob)
      link.href = target
      link.download = name
      link.rel = 'noopener'
      document.body.append(link)
      link.click()
      link.remove()
      setTimeout(() => url.revokeObjectURL(target), 60000)
    }
    return (name: string, blob: Blob): void => {
      const now = Date.now()
      const at = Math.max(now, free)
      free = at + DOWNLOAD_PAUSE
      if (at === now) save(name, blob)
      else setTimeout(() => save(name, blob), at - now)
    }
  }

export { DownloadStore }

import type { Client, Host, Snapshot } from '../core/backend'
import { text } from '../core/bytes'
import { Engine } from '../core/engine'
import { provisionWifi } from '../core/improv'
import type { Journal } from '../core/journal'
import { Stop } from '../core/stop'
import { DownloadStore, type Source, type Store, type Writer } from '../core/store'
import { openGatt } from './bluetooth'
import { hold, type LockEnvironment } from './guard'
import { behind, remember, type Keep } from './mirror'
import { openSerial } from './serial'
import { folderStore, offerDownload, pickFolder, separateFolders, type PickerEnvironment } from './storage'
import type { Session } from './types'
import { openUsb } from './usb'

export interface BrowserEnvironment extends LockEnvironment, PickerEnvironment {
  navigator: LockEnvironment['navigator'] & { usb?: USB; serial?: Serial; bluetooth?: Bluetooth }
  document: Document & LockEnvironment['document']
  URL: { createObjectURL(blob: Blob): string; revokeObjectURL(url: string): void }
  keep: Keep | null
}

const withMirror = (inner: DownloadStore, keep: Keep | null): Store => {
  if (!keep) return inner
  return {
    get label() {
      return inner.label
    },
    open: (path) => inner.open(path),
    remove: (path) => inner.remove(path),
    create: async (path): Promise<Writer> => {
      const writer = await inner.create(path)
      if (path !== 'session.json') return writer
      const parts: Uint8Array[] = []
      return {
        write: async (data) => {
          parts.push(data.slice())
          await writer.write(data)
        },
        close: async () => {
          await writer.close()
          const whole = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0))
          let at = 0
          for (const part of parts) {
            whole.set(part, at)
            at += part.length
          }
          try {
            await remember(keep, JSON.parse(text(whole)) as Journal)
          } catch {
            return
          }
        },
      }
    },
  }
}

interface Parts {
  store: Store
  storage: 'folder' | 'downloads'
  downloads: DownloadStore | null
  first: FileSystemDirectoryHandle | null
}

const start = async (env: BrowserEnvironment, parts: Parts): Promise<Session> => {
  let client: Client | null = null
  const release = await hold(env, () => client?.snapshot().busy != null)
  try {
    const { navigator } = env
    const host: Host = {
      kind: 'browser',
      store: parts.store,
      second: null,
      openSerial: async () => {
        if (!navigator.serial) throw new Stop('E_SERIAL', 'This browser has no Web Serial.')
        return openSerial(navigator.serial)
      },
      openUsb: async () => {
        if (!navigator.usb) throw new Stop('E_USB', 'This browser has no WebUSB.')
        return openUsb(navigator.usb)
      },
      unconfirmed: () => parts.downloads?.unconfirmed(['']) ?? [],
    }
    const engine = await Engine.open(host)
    const listeners = new Set<() => void>()
    engine.subscribe(() => {
      for (const listener of listeners) listener()
    })
    let cached: { base: Snapshot; second: string | null; value: Snapshot } | null = null
    const snapshot = (): Snapshot => {
      const base = engine.snapshot()
      const second = host.second?.label ?? null
      if (cached && cached.base === base && cached.second === second) return cached.value
      const value = second === base.second ? base : { ...base, second }
      cached = { base, second, value }
      return value
    }
    const bluetooth = navigator.bluetooth
    client = {
      snapshot,
      subscribe: (listener) => {
        listeners.add(listener)
        return () => listeners.delete(listener)
      },
      act: (action) => engine.act(action),
      putFile: (role, source: Source) => engine.putFile(role, source),
      wifi: bluetooth
        ? async (ssid, password, onState) => provisionWifi(await openGatt(bluetooth), ssid, password, onState)
        : null,
    }
    const first = parts.first
    let closed = false
    return {
      client,
      storage: parts.storage,
      chooseSecond: first
        ? async () => {
            const second = await pickFolder(env, 'opendot-second')
            await separateFolders(first, second)
            host.second = folderStore(second)
            for (const listener of listeners) listener()
          }
        : null,
      confirmFiles: parts.downloads ? (files) => parts.downloads!.confirm(files) : null,
      saveJournal: parts.downloads ? () => parts.downloads!.journal() : null,
      lost: null,
      close: async () => {
        if (closed) return
        closed = true
        release()
      },
    }
  } catch (error) {
    release()
    throw error
  }
}

export const openFolderSession = async (env: BrowserEnvironment): Promise<Session> => {
  const handle = await pickFolder(env, 'opendot-session')
  return start(env, { store: folderStore(handle), storage: 'folder', downloads: null, first: handle })
}

export const openDownloadSession = async (env: BrowserEnvironment, files: Iterable<File>): Promise<Session> => {
  const downloads = new DownloadStore(offerDownload(env.document, env.URL))
  const chosen = [...files]
  const accepted = await downloads.confirm(chosen)
  if (accepted.refused.length > 0) throw new Stop('E_FILE', 'The same file was chosen twice with different content.')
  const store = withMirror(downloads, env.keep)
  const journal = chosen.find((file) => file.name === 'opendot--session.json')
  if (env.keep && journal) {
    let found: Journal | null = null
    try {
      found = JSON.parse(text(new Uint8Array(await journal.arrayBuffer()))) as Journal
    } catch {
      found = null
    }
    if (await behind(env.keep, found)) {
      throw new Stop('E_SESSION', 'This session.json is older than the one this browser saw last. Choose the newest copy.')
    }
  }
  return start(env, { store, storage: 'downloads', downloads, first: null })
}

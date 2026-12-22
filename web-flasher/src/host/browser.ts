import type { Client, Host, Snapshot } from '../core/backend'
import { text } from '../core/bytes'
import { Engine } from '../core/engine'
import { provisionWifi } from '../core/improv'
import { readJournal, writeJournal, type Journal } from '../core/journal'
import { Stop } from '../core/stop'
import { DownloadStore, isSessionFile, type Source, type Store, type Writer } from '../core/store'
import { openGatt } from './bluetooth'
import { hold, type LockEnvironment } from './guard'
import { newer, remember, type Keep } from './mirror'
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
      unconfirmed: () => parts.downloads?.unconfirmed() ?? [],
      seal: () => parts.downloads?.seal() ?? true,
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
      const value = { ...base, second, unconfirmed: host.unconfirmed() }
      cached = { base, second, value }
      return value
    }
    const announce = (): void => {
      cached = null
      for (const listener of listeners) listener()
    }
    const { downloads } = parts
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
            announce()
          }
        : null,
      confirmFiles: downloads
        ? async (files) => {
            const result = await downloads.confirm(files)
            announce()
            return result
          }
        : null,
      saveJournal: downloads
        ? () => {
            downloads.seal()
            announce()
          }
        : null,
      offerAgain: downloads
        ? () => {
            downloads.offerAgain()
            announce()
          }
        : null,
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

const hashes = (journal: Journal): Map<string, string> => {
  const wanted = new Map(Object.values(journal.files).map((file) => [file.path, file.sha256]))
  if (journal.presave) wanted.set('presave/opendot.tar', journal.presave.sha256)
  for (const file of journal.keys?.stage ?? []) wanted.set(`keys/stage/${file.name}`, file.sha256)
  return wanted
}

const chosenJournal = async (downloads: DownloadStore, files: File[], keep: Keep | null): Promise<Journal | null> => {
  await downloads.confirm(files)
  const journal = await readJournal(downloads)
  const kept = journal && keep ? await newer(keep, journal) : null
  if (!kept) return journal
  await writeJournal(downloads, kept)
  return readJournal(downloads)
}

export const openDownloadSession = async (env: BrowserEnvironment, files: Iterable<File>): Promise<Session> => {
  const downloads = new DownloadStore(offerDownload(env.document, env.URL))
  const chosen = [...files]
  const journal = await chosenJournal(downloads, chosen.filter(isSessionFile), env.keep)
  const wanted = journal ? hashes(journal) : new Map<string, string>()
  const { refused } = await downloads.confirm(chosen.filter((file) => !isSessionFile(file)), wanted)
  if (refused.length > 0) {
    throw new Stop('E_FILE', `These files are not the ones of this session: ${refused.slice(0, 5).join(', ')}. Choose the right copies, or leave them out.`)
  }
  if (journal?.attached) {
    const needed = [...wanted.keys()].filter((path) => /^(old|records|presave)\//.test(path))
    const missing: string[] = []
    for (const path of ['backup/manifest.json', ...needed]) if (!(await downloads.open(path))) missing.push(path)
    if (missing.length > 0) {
      throw new Stop('E_FILE', `The way back needs more files of this session: ${missing.slice(0, 5).join(', ')}. Choose them all together.`)
    }
  }
  return start(env, { store: withMirror(downloads, env.keep), storage: 'downloads', downloads, first: null })
}

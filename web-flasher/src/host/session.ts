import { openGate, type Download, type Gate, type Safe, type SessionRecord } from '../core/gate'
import type { Plan } from '../core/plan'
import { Stop } from '../core/stop'
import { fileOf } from './chosen'
import { takeTab, type LockEnvironment } from './guard'
import { openVault } from './vault'

const NAME = 'opendot'
const STORE = 'session'
const KEY = 'phase'

const answered = <T>(request: IDBRequest<T>): Promise<T> =>
  new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
  })

const opened = async (factory: IDBFactory): Promise<IDBDatabase> => {
  const request = factory.open(NAME, 1)
  request.onupgradeneeded = () => void request.result.createObjectStore(STORE)
  return answered(request)
}

const through = async <T>(factory: IDBFactory, mode: IDBTransactionMode, work: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> => {
  const database = await opened(factory)
  try {
    const transaction = database.transaction(STORE, mode, { durability: 'strict' })
    const kept = new Promise<void>((resolve, reject) => {
      transaction.oncomplete = () => resolve()
      transaction.onabort = () => reject(transaction.error)
    })
    const [value] = await Promise.all([answered(work(transaction.objectStore(STORE))), kept])
    return value
  } finally {
    database.close()
  }
}

export const privateRecord = (factory: () => IDBFactory = () => indexedDB): SessionRecord => ({
  read: async () => {
    const value: unknown = await through(factory(), 'readonly', (store) => store.get(KEY))
    return value === undefined ? null : String(value)
  },
  write: async (phase) => void (await through(factory(), 'readwrite', (store) => store.put(phase, KEY))),
})

export interface Session extends Gate {
  close(): Promise<void>
}

export interface SessionOptions {
  rules: Plan
  download: Download
  record?: SessionRecord
  vault?: () => Safe
}

export const openSession = async (
  env: LockEnvironment,
  { rules, download, record = privateRecord(), vault = openVault }: SessionOptions,
): Promise<Session> => {
  if (!env.navigator.locks) throw new Stop('E_TAB', 'This browser cannot keep a second tab away from the Echo, so nothing is done with it.')
  let lost = (): void => {}
  const gone = new Promise<void>((resolve) => {
    lost = resolve
  })
  const release = await takeTab(env, lost)
  const ended = gone.then(() => {
    throw new Stop('E_TAB', 'This tab lost the flasher while it was opening. Close the other ones and reload the page.')
  })
  const gate = await Promise.race([openGate({ rules, record, vault, download, opened: fileOf }), ended]).catch((error: unknown) => {
    release()
    throw error
  })
  void gone.then(gate.end)
  return {
    ...gate.session,
    close: () => gate.end().then(release),
  }
}

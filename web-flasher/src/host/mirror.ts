import { checkJournal, type Journal } from '../core/journal'

export interface Keep {
  get(nonce: string): Promise<Journal | null>
  set(nonce: string, value: Journal): Promise<void>
}

const NAME = 'opendot-journal'
const TABLE = 'journals'

const wait = <T>(request: IDBRequest<T>): Promise<T> =>
  new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
  })

const finished = (transaction: IDBTransaction): Promise<void> =>
  new Promise((resolve, reject) => {
    transaction.oncomplete = () => resolve()
    transaction.onabort = () => reject(transaction.error)
    transaction.onerror = () => reject(transaction.error)
  })

export const idbKeep = (factory: IDBFactory): Keep => {
  const open = async (): Promise<IDBDatabase> => {
    const request = factory.open(NAME, 1)
    request.onupgradeneeded = () => {
      request.result.createObjectStore(TABLE)
    }
    return wait(request)
  }
  return {
    get: async (nonce) => {
      const db = await open()
      try {
        return ((await wait(db.transaction(TABLE, 'readonly').objectStore(TABLE).get(nonce))) as Journal | undefined) ?? null
      } finally {
        db.close()
      }
    },
    set: async (nonce, value) => {
      const db = await open()
      try {
        const transaction = db.transaction(TABLE, 'readwrite', { durability: 'strict' })
        transaction.objectStore(TABLE).put(value, nonce)
        await finished(transaction)
      } finally {
        db.close()
      }
    },
  }
}

export const remember = async (keep: Keep, journal: Journal): Promise<boolean> => {
  try {
    await keep.set(journal.nonce, journal)
    return true
  } catch {
    return false
  }
}

export const newer = async (keep: Keep, journal: Journal): Promise<Journal | null> => {
  try {
    const kept = await keep.get(journal.nonce)
    return kept && kept.nonce === journal.nonce && kept.revision > journal.revision ? checkJournal(kept) : null
  } catch {
    return null
  }
}

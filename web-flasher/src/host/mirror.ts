import type { Journal } from '../core/journal'

export interface Mark {
  nonce: string
  mode: 'forward' | 'rollback'
  position: number
  rollback: Journal['rollback']
  files: Record<string, { bytes: number; sha256: string }>
}

export interface Keep {
  get(key: string): Promise<Mark | null>
  set(key: string, value: Mark): Promise<void>
}

const NAME = 'opendot-journal'
const TABLE = 'marks'
const KEY = 'last'

export const markOf = (journal: Pick<Journal, 'nonce' | 'mode' | 'position' | 'rollback' | 'files'>): Mark => ({
  nonce: journal.nonce,
  mode: journal.mode,
  position: journal.position,
  rollback: journal.rollback,
  files: Object.fromEntries(Object.entries(journal.files).map(([path, entry]) => [path, { bytes: entry.bytes, sha256: entry.sha256 }])),
})

const wait = <T>(request: IDBRequest<T>): Promise<T> =>
  new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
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
    get: async (key) => {
      const db = await open()
      try {
        return ((await wait(db.transaction(TABLE, 'readonly').objectStore(TABLE).get(key))) as Mark | undefined) ?? null
      } finally {
        db.close()
      }
    },
    set: async (key, value) => {
      const db = await open()
      try {
        await wait(db.transaction(TABLE, 'readwrite').objectStore(TABLE).put(value, key))
      } finally {
        db.close()
      }
    },
  }
}

export const remember = async (keep: Keep, journal: Journal): Promise<void> => {
  try {
    await keep.set(KEY, markOf(journal))
  } catch {
    return
  }
}

export const behind = async (keep: Keep, journal: Journal | null): Promise<boolean> => {
  if (!journal) return false
  let mark: Mark | null
  try {
    mark = await keep.get(KEY)
  } catch {
    return false
  }
  if (!mark || mark.nonce !== journal.nonce) return false
  if (mark.mode === 'rollback' && journal.mode === 'forward') return true
  if (mark.mode === 'forward' && journal.mode === 'forward') return mark.position > journal.position
  return false
}

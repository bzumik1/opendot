import { describe, expect, test } from 'vitest'
import { newJournal, type Journal } from '../../src/core/journal'
import { idbKeep, newer, remember, type Keep } from '../../src/host/mirror'

const journal = (over: Partial<Journal> = {}): Journal => ({ ...newJournal(), nonce: '0123456789abcdef', revision: 3, ...over })

const memory = (): Keep => {
  const data = new Map<string, Journal>()
  return { get: async (nonce) => data.get(nonce) ?? null, set: async (nonce, value) => void data.set(nonce, structuredClone(value)) }
}

const fakeFactory = (stored: Map<string, unknown>, commit: boolean): IDBFactory => {
  const request = <T>(result: T) => {
    const r = { result, error: null, onsuccess: null as (() => void) | null, onerror: null as (() => void) | null, onupgradeneeded: null as (() => void) | null }
    queueMicrotask(() => r.onsuccess?.())
    return r
  }
  const db = {
    createObjectStore: () => {},
    close: () => {},
    transaction: () => {
      const transaction = {
        error: new Error('quota'),
        oncomplete: null as (() => void) | null,
        onabort: null as (() => void) | null,
        onerror: null as (() => void) | null,
        objectStore: () => ({
          get: (key: string) => request(stored.get(key)),
          put: (value: unknown, key: string) => {
            const done = request(key)
            setTimeout(() => {
              if (commit) stored.set(key, structuredClone(value))
              if (commit) transaction.oncomplete?.()
              else transaction.onabort?.()
            }, 1)
            return done
          },
        }),
      }
      return transaction
    },
  }
  return { open: () => request(db) } as unknown as IDBFactory
}

describe('journal mirror', () => {
  test('gives the journal back only when it is newer than the file and of the same session', async () => {
    const keep = memory()
    const late = journal({ revision: 9, mode: 'rollback', rollback: 'write' })
    await remember(keep, late)
    expect(await newer(keep, journal({ revision: 8 }))).toEqual(late)
    expect(await newer(keep, journal({ revision: 9 }))).toBeNull()
    expect(await newer(keep, journal({ revision: 10 }))).toBeNull()
    expect(await newer(keep, journal({ revision: 1, nonce: 'fedcba9876543210' }))).toBeNull()
  })

  test('a damaged journal in the browser never replaces the file', async () => {
    const keep = memory()
    await keep.set('0123456789abcdef', journal({ revision: 9, attached: true }))
    expect(await newer(keep, journal())).toBeNull()
    await keep.set('0123456789abcdef', { ...journal({ revision: 9 }), position: 999 })
    expect(await newer(keep, journal())).toBeNull()
  })

  test('storage failures never stop the flasher', async () => {
    const broken: Keep = { get: async () => Promise.reject(new Error('x')), set: async () => Promise.reject(new Error('x')) }
    expect(await remember(broken, journal())).toBe(false)
    expect(await remember(memory(), journal())).toBe(true)
    expect(await newer(broken, journal())).toBeNull()
  })

  test('the IndexedDB adapter keeps one journal for each session', async () => {
    const stored = new Map<string, unknown>()
    const keep = idbKeep(fakeFactory(stored, true))
    await remember(keep, journal({ revision: 4 }))
    await remember(keep, journal({ revision: 5 }))
    expect([...stored.keys()]).toEqual(['0123456789abcdef'])
    expect((await keep.get('0123456789abcdef'))?.revision).toBe(5)
    expect(await keep.get('fedcba9876543210')).toBeNull()
  })

  test('a write counts only when the transaction completed', async () => {
    const stored = new Map<string, unknown>()
    await expect(idbKeep(fakeFactory(stored, false)).set('0123456789abcdef', journal())).rejects.toThrow('quota')
    expect(stored.size).toBe(0)
  })
})

import { describe, expect, test } from 'vitest'
import { behind, idbKeep, markOf, remember, type Keep, type Mark } from '../../src/host/mirror'
import type { Journal } from '../../src/core/journal'

const journal = (over: Partial<Journal> = {}): Journal =>
  ({
    nonce: 'n1',
    mode: 'forward',
    position: 3,
    rollback: null,
    files: { 'keys/private/x': { bytes: 5, sha256: 'ab', secret: 'SECRET-PLAINTEXT', extra: [1] } },
    phrase: 'NO CONTROLLER',
    seed: 'SEEDHEX',
    ...over,
  }) as unknown as Journal

const memory = (): Keep & { data: Map<string, Mark> } => {
  const data = new Map<string, Mark>()
  return { data, get: async (key) => data.get(key) ?? null, set: async (key, value) => void data.set(key, value) }
}

describe('journal mirror', () => {
  test('stores positions and hashes only, never secrets', async () => {
    const keep = memory()
    await remember(keep, journal())
    const text = JSON.stringify([...keep.data.values()])
    expect(text).not.toContain('SECRET-PLAINTEXT')
    expect(text).not.toContain('SEEDHEX')
    expect(text).not.toContain('NO CONTROLLER')
    expect(Object.keys(markOf(journal())).sort()).toEqual(['files', 'mode', 'nonce', 'position', 'rollback'])
    expect(Object.keys(markOf(journal()).files['keys/private/x'] ?? {}).sort()).toEqual(['bytes', 'sha256'])
  })

  test('sees a session file that is older than what this browser knows', async () => {
    const keep = memory()
    await remember(keep, journal({ position: 5 }))
    expect(await behind(keep, journal({ position: 3 }))).toBe(true)
    expect(await behind(keep, journal({ position: 5 }))).toBe(false)
    expect(await behind(keep, journal({ position: 7 }))).toBe(false)
    expect(await behind(keep, journal({ nonce: 'other', position: 1 }))).toBe(false)
    expect(await behind(keep, null)).toBe(false)
    await remember(keep, journal({ mode: 'rollback', position: 1 }))
    expect(await behind(keep, journal({ mode: 'forward', position: 9 }))).toBe(true)
    expect(await behind(keep, journal({ mode: 'rollback', position: 0 }))).toBe(false)
  })

  test('storage failures never stop the flasher', async () => {
    const broken: Keep = { get: async () => Promise.reject(new Error('x')), set: async () => Promise.reject(new Error('x')) }
    await expect(remember(broken, journal())).resolves.toBeUndefined()
    expect(await behind(broken, journal())).toBe(false)
  })

  test('the IndexedDB adapter writes one small record', async () => {
    const stored = new Map<string, unknown>()
    const request = <T>(result: T) => {
      const r: { result: T; error: null; onsuccess: (() => void) | null; onerror: (() => void) | null; onupgradeneeded?: () => void } = { result, error: null, onsuccess: null, onerror: null }
      queueMicrotask(() => r.onsuccess?.())
      return r
    }
    const db = {
      createObjectStore: () => {},
      close: () => {},
      transaction: () => ({
        objectStore: () => ({
          get: (key: string) => request(stored.get(key)),
          put: (value: unknown, key: string) => {
            stored.set(key, value)
            return request(key)
          },
        }),
      }),
    }
    const factory = {
      open: () => {
        const r = request(db) as ReturnType<typeof request> & { onupgradeneeded: (() => void) | null }
        return r
      },
    } as unknown as IDBFactory
    const keep = idbKeep(factory)
    await remember(keep, journal())
    expect(JSON.stringify([...stored.values()])).not.toContain('SECRET-PLAINTEXT')
    expect((await keep.get('last'))?.nonce).toBe('n1')
  })
})

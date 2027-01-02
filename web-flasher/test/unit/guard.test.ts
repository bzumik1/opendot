import { describe, expect, test } from 'vitest'
import { guardUnload, hold, keepAwake, takeTab, type LockEnvironment, type WakeSentinel } from '../../src/host/guard'
import { framed, refuseFrame } from '../../src/host/frame'

const lockOf = () => {
  let taken = false
  let freed = 0
  return {
    freed: () => freed,
    locks: {
      request: async (_n: string, _o: unknown, cb: (lock: object | null) => Promise<void> | void) => {
        if (taken) {
          await cb(null)
          return
        }
        taken = true
        await cb({})
        taken = false
        freed++
      },
    },
  }
}

describe('page guards', () => {
  test('a second tab is refused until the first lets go', async () => {
    const { locks, freed } = lockOf()
    const env: LockEnvironment = { navigator: { locks } }
    const release = await takeTab(env)
    await expect(takeTab(env)).rejects.toMatchObject({ code: 'E_TAB' })
    release()
    await new Promise((resolve) => setTimeout(resolve, 5))
    expect(freed()).toBe(1)
    await (await takeTab(env))()
  })

  test('without the Web Locks API nothing is blocked', async () => {
    await (await takeTab({ navigator: {} }))()
    const refused = { navigator: { locks: { request: async () => Promise.reject(new Error('no')) } } }
    await expect(takeTab(refused)).rejects.toThrow('no')
  })

  test('the screen lock is taken again after the tab came back', async () => {
    const sentinels: (WakeSentinel & { drop(): void })[] = []
    const handlers: (() => void)[] = []
    const document = {
      visibilityState: 'visible',
      addEventListener: (_t: 'visibilitychange', l: () => void) => handlers.push(l),
      removeEventListener: (_t: 'visibilitychange', l: () => void) => handlers.splice(handlers.indexOf(l), 1),
    }
    const env: LockEnvironment = {
      navigator: {
        wakeLock: {
          request: async () => {
            const sentinel = {
              released: false,
              release: async () => {
                sentinel.released = true
              },
              drop: () => {
                sentinel.released = true
              },
            }
            sentinels.push(sentinel)
            return sentinel
          },
        },
      },
      document,
    }
    const stop = keepAwake(env)
    await new Promise((resolve) => setTimeout(resolve, 5))
    expect(sentinels).toHaveLength(1)
    sentinels[0]?.drop()
    handlers[0]?.()
    await new Promise((resolve) => setTimeout(resolve, 5))
    expect(sentinels).toHaveLength(2)
    stop()
    expect(handlers).toHaveLength(0)
    expect(sentinels[1]?.released).toBe(true)
  })

  test('a refused screen lock does not stop the flasher', async () => {
    const stop = keepAwake({ navigator: { wakeLock: { request: async () => Promise.reject(new Error('no')) } } })
    await new Promise((resolve) => setTimeout(resolve, 5))
    stop()
  })

  test('closing the page asks for confirmation only while busy', () => {
    let handler: ((event: BeforeUnloadEvent) => void) | null = null
    let busy = false
    const env: LockEnvironment = {
      navigator: {},
      addEventListener: (_t, l) => {
        handler = l
      },
      removeEventListener: () => {
        handler = null
      },
    }
    const stop = guardUnload(env, () => busy)
    const event = () => {
      const e = { prevented: false, returnValue: 'x', preventDefault() { this.prevented = true } }
      handler?.(e as unknown as BeforeUnloadEvent)
      return e
    }
    expect(event().prevented).toBe(false)
    busy = true
    const e = event()
    expect(e.prevented).toBe(true)
    expect(e.returnValue).toBe('')
    stop()
    expect(handler).toBeNull()
  })

  test('hold releases everything once', async () => {
    const { locks, freed } = lockOf()
    const release = await hold({ navigator: { locks } }, () => false)
    release()
    release()
    await new Promise((resolve) => setTimeout(resolve, 5))
    expect(freed()).toBe(1)
  })

  test('framed pages are refused', () => {
    const body = { replaceChildren: (..._n: unknown[]) => { shown.push(String(_n[0])) } }
    const shown: string[] = []
    const same = {}
    expect(framed({ self: same, top: same })).toBe(false)
    expect(framed({ self: {}, top: {} })).toBe(true)
    const hostile = { self: {}, get top(): unknown { throw new Error('cross origin') } }
    expect(framed(hostile)).toBe(true)
    expect(() => refuseFrame({ self: same, top: same, document: { body } })).not.toThrow()
    expect(() => refuseFrame({ self: {}, top: {}, document: { body } })).toThrow('frame')
    expect(shown[0]).toContain('own browser tab')
  })
})

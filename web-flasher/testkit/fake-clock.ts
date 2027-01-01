import type { Clock } from '../src/core/clock'

export interface FakeClock extends Clock {
  advance(ms: number): Promise<void>
  step(): Promise<boolean>
  finish<T>(promise: Promise<T>): Promise<T>
}

export const flush = async (): Promise<void> => {
  for (let i = 0; i < 4; i++) await new Promise((resolve) => setImmediate(resolve))
}

export const fakeClock = (): FakeClock => {
  let time = 0
  let order = 0
  const timers = new Map<number, { at: number; run: () => void }>()
  const earliest = (): [number, { at: number; run: () => void }] | undefined => [...timers].sort((a, b) => a[1].at - b[1].at || a[0] - b[0])[0]
  const fire = async (): Promise<boolean> => {
    const next = earliest()
    if (!next) return false
    timers.delete(next[0])
    time = next[1].at
    next[1].run()
    await flush()
    return true
  }
  return {
    now: () => time,
    after: (ms, run) => {
      const id = order++
      timers.set(id, { at: time + ms, run })
      return () => void timers.delete(id)
    },
    advance: async (ms) => {
      const end = time + ms
      await flush()
      while ((earliest()?.[1].at ?? Infinity) <= end) await fire()
      time = end
    },
    step: fire,
    finish: async (promise) => {
      let settled = false
      void promise.then(
        () => (settled = true),
        () => (settled = true),
      )
      await flush()
      while (!settled) {
        if (!earliest()) throw new Error('nothing left to wait for')
        await fire()
      }
      return promise
    },
  }
}

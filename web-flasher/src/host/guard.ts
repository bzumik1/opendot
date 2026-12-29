import { Stop } from '../core/stop'

export interface LockEnvironment {
  navigator: {
    locks?: {
      request(
        name: string,
        options: { ifAvailable: true },
        callback: (lock: object | null) => Promise<void> | void,
      ): Promise<unknown>
    }
    wakeLock?: { request(kind: 'screen'): Promise<WakeSentinel> }
  }
  document?: {
    visibilityState: string
    addEventListener(type: 'visibilitychange', listener: () => void): void
    removeEventListener(type: 'visibilitychange', listener: () => void): void
  }
  addEventListener?(type: 'beforeunload', listener: (event: BeforeUnloadEvent) => void): void
  removeEventListener?(type: 'beforeunload', listener: (event: BeforeUnloadEvent) => void): void
}

export interface WakeSentinel {
  released: boolean
  release(): Promise<void>
  addEventListener?(type: 'release', listener: () => void): void
}

export const LOCK_NAME = 'opendot-web-flasher'

export const takeTab = async (env: LockEnvironment, lost: () => void = () => {}): Promise<() => void> => {
  const locks = env.navigator.locks
  if (!locks) return () => {}
  let release: () => void = () => {}
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  const granted = await new Promise<boolean>((resolve, reject) => {
    locks
      .request(LOCK_NAME, { ifAvailable: true }, (lock) => {
        if (lock === null) {
          resolve(false)
          return
        }
        resolve(true)
        return held
      })
      .catch((error: unknown) => {
        lost()
        reject(error)
      })
  })
  if (!granted) throw new Stop('E_TAB', 'The flasher is already open in another tab or window. Close that one first.')
  return release
}

export const keepAwake = (env: LockEnvironment): (() => void) => {
  const wake = env.navigator.wakeLock
  if (!wake) return () => {}
  let sentinel: WakeSentinel | null = null
  let closed = false
  const take = async (): Promise<void> => {
    if (closed || (sentinel && !sentinel.released)) return
    try {
      const next = await wake.request('screen')
      if (closed) await next.release().catch(() => {})
      else sentinel = next
    } catch {
      sentinel = null
    }
  }
  const visible = (): void => {
    if (env.document?.visibilityState === 'visible') void take()
  }
  env.document?.addEventListener('visibilitychange', visible)
  void take()
  return () => {
    closed = true
    env.document?.removeEventListener('visibilitychange', visible)
    void sentinel?.release().catch(() => {})
  }
}

export const guardUnload = (env: LockEnvironment, busy: () => boolean): (() => void) => {
  const handler = (event: BeforeUnloadEvent): void => {
    if (!busy()) return
    event.preventDefault()
    event.returnValue = ''
  }
  env.addEventListener?.('beforeunload', handler)
  return () => env.removeEventListener?.('beforeunload', handler)
}

export const hold = async (env: LockEnvironment, busy: () => boolean): Promise<() => void> => {
  const release = await takeTab(env)
  const awake = keepAwake(env)
  const unload = guardUnload(env, busy)
  let done = false
  return () => {
    if (done) return
    done = true
    unload()
    awake()
    release()
  }
}

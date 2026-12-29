import type { Action, Client, Snapshot } from '../core/backend'
import { sized } from '../core/roles'
import { LinkLost, Stop } from '../core/stop'
import type { Source } from '../core/store'
import { hold, type LockEnvironment } from './guard'
import type { LostReason, Session } from './types'

export interface SocketLike {
  readyState: number
  onopen: ((event: unknown) => void) | null
  onmessage: ((event: { data: unknown }) => void) | null
  onclose: ((event: { code: number }) => void) | null
  onerror: ((event: unknown) => void) | null
  send(data: string): void
  close(code?: number): void
}

export interface CompanionEnvironment extends LockEnvironment {
  location: { port: string; hostname: string }
  fetch(input: string, init: { method: string; headers: Record<string, string>; body: string | Blob }): Promise<{
    ok: boolean
    status: number
    json(): Promise<unknown>
  }>
  WebSocket: new (url: string) => SocketLike
  timeout?: number
}

const CODE = /^[A-Za-z0-9_-]{43}$/

const failure = (value: unknown, fallback: Stop): Stop => {
  const error = (value as { error?: { code?: unknown; text?: unknown } } | null)?.error
  if (error && typeof error.code === 'string' && typeof error.text === 'string') return new Stop(error.code, error.text)
  return fallback
}

const BLOCK = 4194304

interface Pending {
  resolve(value: string | null): void
  reject(error: Error): void
  onState?: (state: string) => void
}

export const openCompanionSession = async (env: CompanionEnvironment, code: string): Promise<Session> => {
  if (!CODE.test(code)) throw new Stop('E_CODE', 'The link has no valid code. Press Enter in the terminal for a new link.')
  if (env.location.hostname !== '127.0.0.1' || !/^[0-9]{1,5}$/.test(env.location.port)) throw new Stop('E_COMPANION', 'The companion must be opened at its own 127.0.0.1 address.')
  const base = `http://127.0.0.1:${env.location.port}`
  const wait = env.timeout ?? 10000
  let busy = false
  let client: Client | null = null
  const release = await hold(env, () => client?.snapshot().busy != null || busy)
  let socket: SocketLike | null = null
  try {
    let token: string | null
    try {
      const answer = await env.fetch(`${base}/api/token`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ code }),
      })
      if (answer.status === 403) {
        throw new Stop('E_CODE', 'The companion refused this code. Press Enter in the terminal for a new link and open that one.')
      }
      if (!answer.ok) throw new Stop('E_COMPANION', 'The companion did not give a session.')
      const body = (await answer.json()) as { token?: unknown }
      token = typeof body.token === 'string' && /^[A-Za-z0-9_-]{43}$/.test(body.token) ? body.token : null
    } catch (error) {
      if (error instanceof Stop) throw error
      throw new Stop('E_COMPANION', 'The companion cannot be reached. Is it still running in the terminal?')
    }
    if (!token) throw new Stop('E_COMPANION', 'The companion gave an unusable answer.')
    const secret = token
    token = null

    const listeners = new Set<() => void>()
    const gone = new Set<(text: string, reason: LostReason) => void>()
    const pending = new Map<number, Pending>()
    let current: Snapshot | null = null
    let page: string | null = null
    let next = 1
    let ended = false
    const sock = new env.WebSocket(`ws://127.0.0.1:${env.location.port}/api/session`)
    socket = sock

    const lose = (text: string, reason: LostReason = 'gone'): void => {
      if (ended) return
      ended = true
      release()
      for (const entry of pending.values()) entry.reject(new LinkLost(text))
      pending.clear()
      for (const listener of gone) listener(text, reason)
    }

    const first = new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Stop('E_COMPANION', 'The companion did not answer in time.')), wait)
      const done = (action: () => void): void => {
        clearTimeout(timer)
        action()
      }
      sock.onopen = () => sock.send(JSON.stringify({ type: 'auth', token: secret }))
      sock.onerror = () => done(() => reject(new Stop('E_COMPANION', 'The companion cannot be reached.')))
      sock.onclose = (event) => {
        const text = closeText(event.code)
        done(() => reject(new Stop(event.code === 4401 ? 'E_CODE' : 'E_COMPANION', text)))
        lose(text, closeReason(event.code))
      }
      sock.onmessage = (event) => {
        const message = parse(event.data)
        if (message?.type === 'page' && typeof message.id === 'string' && CODE.test(message.id)) page = message.id
        if (message?.type === 'snapshot') {
          if (page === null) return done(() => reject(new Stop('E_COMPANION', 'The companion gave an unusable answer.')))
          current = message.snapshot as Snapshot
          done(resolve)
        }
      }
    })
    await first

    sock.onerror = () => lose('The connection to the companion was lost.')
    sock.onclose = (event) => lose(closeText(event.code), closeReason(event.code))
    sock.onmessage = (event) => {
      const message = parse(event.data)
      if (!message) return
      if (message.type === 'snapshot') {
        current = message.snapshot as Snapshot
        for (const listener of listeners) listener()
        return
      }
      const id = typeof message.id === 'number' ? message.id : -1
      const entry = pending.get(id)
      if (!entry) return
      if (message.type === 'wifi' && typeof message.state === 'string') {
        entry.onState?.(message.state)
        return
      }
      if (message.type !== 'result') return
      pending.delete(id)
      if (message.error) entry.reject(failure(message, new Stop('E_COMPANION', 'The companion reported an error.')))
      else entry.resolve(typeof message.value === 'string' ? message.value : null)
    }

    const call = (message: Record<string, unknown>, onState?: (state: string) => void): Promise<string | null> =>
      new Promise((resolve, reject) => {
        if (ended) {
          reject(new LinkLost('The connection to the companion was lost.'))
          return
        }
        const id = next++
        pending.set(id, { resolve, reject, onState })
        try {
          sock.send(JSON.stringify({ ...message, id }))
        } catch {
          pending.delete(id)
          reject(new LinkLost('The connection to the companion was lost.'))
        }
      })

    client = {
      snapshot: () => current as Snapshot,
      subscribe: (listener) => {
        listeners.add(listener)
        return () => listeners.delete(listener)
      },
      act: (action: Action) => call({ type: 'act', action }),
      putFile: async (role: string, source: Source) => {
        sized(role, source.size)
        const parts: Uint8Array[] = []
        for (let at = 0; at < source.size; at += BLOCK) parts.push(await source.read(at, Math.min(BLOCK, source.size - at)))
        const body = new Blob(parts as BlobPart[])
        if (ended) throw new LinkLost('The file could not be sent to the companion.')
        busy = true
        try {
          let answer
          try {
            answer = await env.fetch(`${base}/api/file`, {
              method: 'POST',
              headers: { Authorization: `Bearer ${secret}`, 'X-Opendot-Page': page as string, 'X-Opendot-Role': role, 'Content-Type': 'application/octet-stream' },
              body,
            })
          } catch {
            throw new LinkLost('The file could not be sent to the companion.')
          }
          if (answer.status === 204) return
          let value: unknown = null
          try {
            value = await answer.json()
          } catch {
            value = null
          }
          throw failure(value, new Stop('E_COMPANION', `The companion refused the file (${answer.status}).`))
        } finally {
          busy = false
        }
      },
      wifi: (ssid, password, onState) => call({ type: 'wifi', ssid, password }, onState).then(() => undefined),
    }
    let closed = false
    return {
      client,
      storage: 'companion',
      chooseSecond: null,
      confirmFiles: null,
      saveJournal: null,
      offerAgain: null,
      lost: (listener) => {
        gone.add(listener)
      },
      close: async () => {
        if (closed) return
        closed = true
        ended = true
        for (const entry of pending.values()) entry.reject(new LinkLost('The session was closed.'))
        pending.clear()
        gone.clear()
        try {
          sock.close(1000)
        } catch {
          release()
        }
        release()
      },
    }
  } catch (error) {
    try {
      socket?.close(1000)
    } catch {
      release()
    }
    release()
    throw error
  }
}

const closeText = (code: number): string => {
  if (code === 4401) return 'The companion refused the session. Press Enter in the terminal for a new link.'
  if (code === 4409) return 'Another browser tab took over this session.'
  return 'The connection to the companion was lost.'
}

const closeReason = (code: number): LostReason => (code === 4409 ? 'taken' : 'gone')

const parse = (data: unknown): { type?: string; [key: string]: unknown } | null => {
  if (typeof data !== 'string') return null
  try {
    const value = JSON.parse(data) as unknown
    return value !== null && typeof value === 'object' ? (value as { type?: string }) : null
  } catch {
    return null
  }
}

export const openCompanionFromPage = (code: string): Promise<Session> => {
  const page = globalThis as unknown as CompanionEnvironment & { document: Document }
  return openCompanionSession(
    {
      navigator: page.navigator,
      document: page.document,
      location: page.location,
      fetch: (input, init) => globalThis.fetch(input, init),
      WebSocket: globalThis.WebSocket as unknown as CompanionEnvironment['WebSocket'],
      addEventListener: globalThis.addEventListener.bind(globalThis),
      removeEventListener: globalThis.removeEventListener.bind(globalThis),
    },
    code,
  )
}

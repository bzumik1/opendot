import { describe, expect, test } from 'vitest'
import { openCompanionSession, type CompanionEnvironment, type SocketLike } from '../../src/host/companion'
import { takeCode } from '../../src/host/fragment'
import { LinkLost, Stop } from '../../src/core/stop'
import { bytesSource } from '../../src/core/store'

const CODE = 'A'.repeat(43)
const TOKEN = 'B'.repeat(43)
const PAGE = 'C'.repeat(43)

class FakeSocket implements SocketLike {
  static last: FakeSocket
  readyState = 0
  onopen: SocketLike['onopen'] = null
  onmessage: SocketLike['onmessage'] = null
  onclose: SocketLike['onclose'] = null
  onerror: SocketLike['onerror'] = null
  sent: Record<string, unknown>[] = []
  closed: number | null = null
  url: string
  constructor(url: string) {
    this.url = url
    FakeSocket.last = this
  }
  send(data: string): void {
    this.sent.push(JSON.parse(data) as Record<string, unknown>)
  }
  close(code?: number): void {
    this.closed = code ?? 1000
  }
  open(): void {
    this.onopen?.({})
  }
  push(message: unknown): void {
    this.onmessage?.({ data: JSON.stringify(message) })
  }
}

interface Call {
  input: string
  init: { method: string; headers: Record<string, string>; body: string | Blob }
}

const environment = (over: Partial<CompanionEnvironment> = {}, calls: Call[] = [], status = 200): CompanionEnvironment => ({
  navigator: {},
  location: { port: '8123', hostname: '127.0.0.1' },
  fetch: async (input, init) => {
    calls.push({ input, init })
    if (input.endsWith('/api/token')) return { ok: status !== 403, status: status === 403 ? 403 : 200, json: async () => ({ token: TOKEN }) }
    return { ok: status === 204, status, json: async () => ({ error: { code: 'E_X', text: 'bad file' } }) }
  },
  WebSocket: FakeSocket,
  timeout: 200,
  ...over,
})

const snap = (extra: Record<string, unknown> = {}) => ({ type: 'snapshot', snapshot: { busy: null, step: 'x', ...extra } })

const connect = async (env = environment()) => {
  const opening = openCompanionSession(env, CODE)
  await new Promise((resolve) => setTimeout(resolve, 5))
  const socket = FakeSocket.last
  socket.open()
  socket.push({ type: 'page', id: PAGE })
  socket.push(snap())
  return { session: await opening, socket }
}

describe('companion client', () => {
  test('exchanges the code, authenticates over the socket and keeps the token out of reach', async () => {
    const calls: Call[] = []
    const { session, socket } = await connect(environment({}, calls))
    expect(calls[0]?.input).toBe('http://127.0.0.1:8123/api/token')
    expect(JSON.parse(calls[0]?.init.body as string)).toEqual({ code: CODE })
    expect(socket.url).toBe('ws://127.0.0.1:8123/api/session')
    expect(socket.sent[0]).toEqual({ type: 'auth', token: TOKEN })
    expect(session.storage).toBe('companion')
    expect(session.chooseSecond).toBeNull()
    expect(JSON.stringify(session)).not.toContain(TOKEN)
    expect(JSON.stringify(Object.keys(session.client))).not.toContain(TOKEN)
    await session.close()
  })

  test('keeps the latest snapshot and tells subscribers', async () => {
    const { session, socket } = await connect()
    let seen = 0
    const stop = session.client.subscribe(() => seen++)
    socket.push(snap({ step: 'y' }))
    expect((session.client.snapshot() as unknown as { step: string }).step).toBe('y')
    expect(seen).toBe(1)
    stop()
    socket.push(snap({ step: 'z' }))
    expect(seen).toBe(1)
    await session.close()
  })

  test('answers an action with its result or its error', async () => {
    const { session, socket } = await connect()
    const ok = session.client.act({ type: 'noop' } as never)
    expect(socket.sent[1]).toMatchObject({ type: 'act', id: 1 })
    socket.push({ type: 'result', id: 1, value: 'done' })
    await expect(ok).resolves.toBe('done')
    const bad = session.client.act({ type: 'noop' } as never)
    socket.push({ type: 'result', id: 2, error: { code: 'E_NOPE', text: 'no way' } })
    await expect(bad).rejects.toMatchObject({ code: 'E_NOPE', message: 'no way' })
    await session.close()
  })

  test('passes Wi-Fi states and the result', async () => {
    const { session, socket } = await connect()
    const states: string[] = []
    const run = session.client.wifi?.('MyNet', 'password1', (state) => states.push(state))
    expect(socket.sent[1]).toMatchObject({ type: 'wifi', ssid: 'MyNet', id: 1 })
    socket.push({ type: 'wifi', id: 1, state: 'authorized' })
    socket.push({ type: 'result', id: 1, value: null })
    await run
    expect(states).toEqual(['authorized'])
    await session.close()
  })

  test('sends a file with the bearer token, the role and the right type', async () => {
    const calls: Call[] = []
    const { session } = await connect(environment({}, calls, 204))
    await session.client.putFile('flasher', bytesSource(new Uint8Array(10).fill(3)))
    const call = calls.find((entry) => entry.input.endsWith('/api/file'))
    expect(call?.input).toBe('http://127.0.0.1:8123/api/file')
    expect(call?.init.headers).toEqual({ Authorization: `Bearer ${TOKEN}`, 'X-Opendot-Page': PAGE, 'X-Opendot-Role': 'flasher', 'Content-Type': 'application/octet-stream' })
    expect((call?.init.body as Blob).size).toBe(10)
    await session.close()
  })

  test('a page that lost the session sends no file', async () => {
    const calls: Call[] = []
    const { session, socket } = await connect(environment({}, calls, 204))
    socket.onclose?.({ code: 4409 })
    await expect(session.client.putFile('flasher', bytesSource(new Uint8Array(1)))).rejects.toBeInstanceOf(LinkLost)
    expect(calls.some((entry) => entry.input.endsWith('/api/file'))).toBe(false)
    await session.close()
  })

  test('a companion that names no page is refused', async () => {
    const opening = openCompanionSession(environment(), CODE)
    await new Promise((resolve) => setTimeout(resolve, 5))
    FakeSocket.last.open()
    FakeSocket.last.push(snap())
    await expect(opening).rejects.toMatchObject({ code: 'E_COMPANION' })
  })

  test('a refused file shows the companion error', async () => {
    const calls: Call[] = []
    const env = environment({}, calls)
    const fetcher = env.fetch
    env.fetch = async (input, init) => (input.endsWith('/api/file') ? { ok: false, status: 409, json: async () => ({ error: { code: 'E_ORDER', text: 'wrong step' } }) } : fetcher(input, init))
    const { session } = await connect(env)
    await expect(session.client.putFile('flasher', bytesSource(new Uint8Array(1)))).rejects.toMatchObject({ code: 'E_ORDER' })
    await session.close()
  })

  test('closing with 4401 or a wrong code refuses the session', async () => {
    const opening = openCompanionSession(environment(), CODE)
    await new Promise((resolve) => setTimeout(resolve, 5))
    FakeSocket.last.open()
    FakeSocket.last.onclose?.({ code: 4401 })
    await expect(opening).rejects.toMatchObject({ code: 'E_CODE' })
    await expect(openCompanionSession(environment({}, [], 403), CODE)).rejects.toMatchObject({ code: 'E_CODE' })
  })

  test('a lost session frees the browser lock and says why', async () => {
    for (const [code, reason] of [[4409, 'taken'], [1006, 'gone']] as const) {
      let free = false
      const locks: NonNullable<CompanionEnvironment['navigator']['locks']> = {
        request: async (_name, _options, callback) => {
          await callback({})
          free = true
        },
      }
      const { session, socket } = await connect(environment({ navigator: { locks } }))
      const seen: string[] = []
      session.lost?.((_, why) => seen.push(why))
      expect(free).toBe(false)
      socket.onclose?.({ code })
      await new Promise((resolve) => setTimeout(resolve, 0))
      expect(free).toBe(true)
      expect(seen).toEqual([reason])
      await session.close()
    }
  })

  test('a takeover and a lost connection end the session and fail pending calls', async () => {
    const { session, socket } = await connect()
    const lost: string[] = []
    session.lost?.((text) => lost.push(text))
    const pending = session.client.act({ type: 'noop' } as never)
    socket.onclose?.({ code: 4409 })
    await expect(pending).rejects.toBeInstanceOf(LinkLost)
    expect(lost[0]).toContain('Another browser tab')
    await expect(session.client.act({ type: 'noop' } as never)).rejects.toBeInstanceOf(LinkLost)
    await session.close()
    const second = await connect()
    const gone: string[] = []
    second.session.lost?.((text) => gone.push(text))
    second.socket.onerror?.({})
    expect(gone).toHaveLength(1)
    await second.session.close()
  })

  test('refuses a bad code, a foreign host and a missing answer', async () => {
    await expect(openCompanionSession(environment(), 'short')).rejects.toMatchObject({ code: 'E_CODE' })
    await expect(openCompanionSession(environment({ location: { port: '8123', hostname: 'example.org' } }), CODE)).rejects.toMatchObject({ code: 'E_COMPANION' })
    await expect(openCompanionSession(environment({ location: { port: 'x', hostname: '127.0.0.1' } }), CODE)).rejects.toMatchObject({ code: 'E_COMPANION' })
    await expect(openCompanionSession(environment({ fetch: async () => Promise.reject(new Error('down')) }), CODE)).rejects.toMatchObject({ code: 'E_COMPANION' })
    const silent = openCompanionSession(environment(), CODE)
    await expect(silent).rejects.toBeInstanceOf(Stop)
  })

  test('takes the tab lock and gives it back', async () => {
    let held = 0
    let released = 0
    const locks = {
      request: async (_name: string, _options: unknown, callback: (lock: object | null) => Promise<void> | void) => {
        held++
        await callback({})
        released++
      },
    }
    const { session } = await connect(environment({ navigator: { locks } }))
    expect(held).toBe(1)
    await session.close()
    await new Promise((resolve) => setTimeout(resolve, 5))
    expect(released).toBe(1)
  })
})

describe('code in the address', () => {
  const page = (hash: string) => {
    const log: string[] = []
    return {
      log,
      win: {
        location: { hash, pathname: '/app', search: '?a=1' },
        history: { replaceState: (_s: unknown, _t: string, url: string) => log.push(`replace ${url}`) },
      },
    }
  }

  test('removes the fragment first and returns a valid code', () => {
    const { win, log } = page(`#code=${CODE}`)
    expect(takeCode(win)).toBe(CODE)
    expect(log).toEqual(['replace /app?a=1'])
  })

  test('removes the fragment even when the code is wrong', () => {
    for (const hash of ['#code=short', '#other=1', `#code=${CODE}x`, '#code=']) {
      const { win, log } = page(hash)
      expect(takeCode(win)).toBeNull()
      expect(log).toHaveLength(1)
    }
    const empty = page('')
    expect(takeCode(empty.win)).toBeNull()
    expect(empty.log).toHaveLength(0)
  })
})

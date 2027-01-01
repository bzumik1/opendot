import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest'
import { plan } from '../../src/core/plan'
import { filterOf, webCable } from '../../src/host/cable'
import { webSerial } from '../../src/host/web-serial'

interface Fake extends EventTarget {
  connected?: boolean
  opens: number
  broken: number
  open: () => Promise<void>
  writable: WritableStream | null
}

const port = (stage: 'loader' | 'installer' | 'opendot', broken = 0, connected?: boolean): Fake => {
  const fake = Object.assign(new EventTarget(), {
    opens: 0,
    broken,
    ...(connected === undefined ? {} : { connected }),
    readable: null as ReadableStream | null,
    writable: null as WritableStream | null,
    getInfo: () => filterOf(plan, stage),
    open: async (): Promise<void> => {
      fake.opens += 1
      if (fake.broken-- > 0) throw new DOMException('Failed to open serial port.', 'NetworkError')
      fake.readable = new ReadableStream()
      fake.writable = new WritableStream()
    },
    close: async (): Promise<void> => {},
  })
  return fake
}

const browser = () => {
  const ports: Fake[] = []
  const asked: unknown[] = []
  const looked = { times: 0 }
  let answer: 'pick' | 'cancel' = 'pick'
  const serial = Object.assign(new EventTarget(), {
    getPorts: async () => {
      looked.times += 1
      return ports.slice()
    },
    requestPort: async (options: unknown) => {
      asked.push(options)
      if (answer === 'cancel') throw new DOMException('No port selected by the user.', 'NotFoundError')
      return ports[0]
    },
  })
  return {
    ports,
    asked,
    looked,
    hands: webSerial(serial as unknown as Serial),
    cancel: () => (answer = 'cancel'),
    appear: (fake: Fake) => {
      ports.push(fake)
      serial.dispatchEvent(new Event('connect'))
    },
    cable: webCable(serial as unknown as Serial, plan),
  }
}

const settled = async <T>(work: Promise<T>): Promise<{ value: T } | { code: string }> => work.then((value) => ({ value }), (error: { code: string }) => ({ code: error.code }))

describe('the cable of the page', () => {
  beforeEach(() => void vi.useFakeTimers())
  afterEach(() => void vi.useRealTimers())

  test('asks for the known ports before it waits for the Echo, because Chrome reports a new port only then', () => {
    const { hands, looked } = browser()
    expect(looked.times).toBe(0)
    const stop = hands.arrivals(() => {})
    expect(looked.times).toBe(1)
    stop()
  })

  test('each stage has its own numbers', () => {
    const all = (['loader', 'installer', 'opendot'] as const).map((stage) => JSON.stringify(filterOf(plan, stage)))
    expect(new Set(all).size).toBe(3)
  })

  test('a port that is there already is allowed at once, and one of another stage is not', async () => {
    const { cable, ports } = browser()
    ports.push(port('loader'))
    expect(await cable.allowed('loader')).toBe(true)
    const other = cable.allowed('installer')
    await vi.advanceTimersByTimeAsync(20000)
    expect(await other).toBe(false)
  })

  test('a port that appears while the page waits needs no question', async () => {
    const { cable, appear } = browser()
    const allowed = cable.allowed('installer')
    await vi.advanceTimersByTimeAsync(9000)
    appear(port('installer'))
    await vi.advanceTimersByTimeAsync(0)
    expect(await allowed).toBe(true)
  })

  test('a port that is only remembered does not count as there', async () => {
    const { cable, ports } = browser()
    ports.push(port('loader', 0, false))
    const allowed = cable.allowed('loader')
    await vi.advanceTimersByTimeAsync(6000)
    expect(await allowed).toBe(false)
    expect(ports[0]?.opens).toBe(0)
  })

  test('the question names only the numbers of the stage, and a closed window is an answer', async () => {
    const { cable, asked, cancel } = browser()
    expect(await cable.ask('installer')).toBe(true)
    expect(asked).toEqual([{ filters: [filterOf(plan, 'installer')] }])
    cancel()
    expect(await cable.ask('installer')).toBe(false)
  })

  test('a port that does not open yet is tried again', async () => {
    const { cable, appear } = browser()
    const slow = port('installer', 2)
    const next = settled(cable.next('installer', 10000))
    await vi.advanceTimersByTimeAsync(3000)
    appear(slow)
    await vi.advanceTimersByTimeAsync(1100)
    expect(await next).toHaveProperty('value')
    expect(slow.opens).toBe(3)
  })

  test('data that the Echo does not take end as a lost connection, and nothing more is sent', async () => {
    const { cable, ports } = browser()
    const full = port('installer')
    const open = full.open
    const taken: number[] = []
    let take = (): void => {}
    full.open = async () => {
      await open()
      full.writable = new WritableStream({
        write: (data: Uint8Array) => {
          taken.push(data.length)
          return new Promise<void>((resolve) => (take = resolve))
        },
      })
    }
    ports.push(full)
    const found = await cable.next('installer', 2000)
    const ready = vi.fn()
    const sent = settled(found.send(new Uint8Array(8192), ready))
    await vi.advanceTimersByTimeAsync(19000)
    expect(taken).toEqual([4096])
    await vi.advanceTimersByTimeAsync(1100)
    expect(await sent).toEqual({ code: 'E_LINK' })
    take()
    await vi.advanceTimersByTimeAsync(1000)
    expect(taken).toEqual([4096])
    expect(ready).toHaveBeenCalledTimes(1)
  })

  test('the wait for a port ends with the lost connection, and for a held one with its own reason', async () => {
    const { cable, ports } = browser()
    const none = settled(cable.next('loader', 2000))
    await vi.advanceTimersByTimeAsync(2600)
    expect(await none).toEqual({ code: 'E_LINK' })
    ports.push(port('loader', Infinity))
    const held = settled(cable.next('loader', 2000))
    await vi.advanceTimersByTimeAsync(2600)
    expect(await held).toEqual({ code: 'E_SERIAL' })
  })
})

import { describe, expect, test } from 'vitest'
import { COMMAND, ERROR, RESULT, STATE, parseResult, provisionWifi, wifiPacket, type GattLink } from '../../src/core/improv'

type Listener = (data: Uint8Array) => void

const mock = (script: (link: Mock) => void, initial = 2) => {
  const link: Mock = {
    listeners: new Map(),
    written: [],
    closed: false,
    lost: () => {},
    state: initial,
    async read() {
      return Uint8Array.of(link.state)
    },
    async subscribe(uuid, listener) {
      link.listeners.set(uuid, listener)
    },
    async write(uuid, data) {
      link.written.push([uuid, new Uint8Array(data)])
      script(link)
    },
    onLost(listener) {
      link.lost = listener
    },
    async close() {
      link.closed = true
    },
    emit(uuid, data) {
      link.listeners.get(uuid)?.(Uint8Array.from(data))
    },
  }
  return link
}

interface Mock extends GattLink {
  listeners: Map<string, Listener>
  written: [string, Uint8Array][]
  closed: boolean
  lost: () => void
  state: number
  emit(uuid: string, data: number[]): void
}

const okResult = [1, 1, 0, 2]
const fast = { authorize: 80, connect: 80 }

describe('Improv Wi-Fi over Bluetooth', () => {
  test('success writes one packet and reports states', async () => {
    const states: string[] = []
    const link = mock((l) => {
      l.emit(STATE, [3])
      l.emit(RESULT, [1, 1, 0, 2])
    })
    link.read = async () => Uint8Array.of(2)
    await provisionWifi(link, 'MyNet', 'password1', (s) => states.push(s), fast)
    expect(link.written).toHaveLength(1)
    expect(link.written[0]?.[0]).toBe(COMMAND)
    expect(states).toContain('provisioning')
    expect(link.closed).toBe(true)
    expect(okResult).toHaveLength(4)
  })

  test('a wrong password is reported in plain words', async () => {
    const link = mock((l) => l.emit(ERROR, [3]))
    await expect(provisionWifi(link, 'MyNet', 'password1', () => {}, fast)).rejects.toMatchObject({ code: 'E_WIFI', message: expect.stringContaining('Check the name and the password') })
    expect(link.closed).toBe(true)
  })

  test('the action button is needed, and a timeout is reported', async () => {
    const link = mock(() => {}, 1)
    await expect(provisionWifi(link, 'MyNet', 'password1', () => {}, fast)).rejects.toMatchObject({ code: 'E_TIMEOUT' })
    const pressed = mock((l) => l.emit(RESULT, [1, 1, 0, 2]), 1)
    const run = provisionWifi(pressed, 'MyNet', 'password1', () => {}, { authorize: 500, connect: 500 })
    await new Promise((resolve) => setTimeout(resolve, 20))
    pressed.emit(STATE, [2])
    await run
    expect(pressed.written).toHaveLength(1)
    const refused = mock(() => {}, 1)
    const wait = provisionWifi(refused, 'MyNet', 'password1', () => {}, { authorize: 500, connect: 500 })
    await new Promise((resolve) => setTimeout(resolve, 20))
    refused.emit(ERROR, [4])
    await expect(wait).rejects.toMatchObject({ message: expect.stringContaining('action button') })
  })

  test('a lost link and a busy Echo fail', async () => {
    const lost = mock((l) => l.lost())
    await expect(provisionWifi(lost, 'MyNet', 'password1', () => {}, fast)).rejects.toMatchObject({ code: 'E_LINK' })
    const busy = mock(() => {}, 3)
    await expect(provisionWifi(busy, 'MyNet', 'password1', () => {}, fast)).rejects.toMatchObject({ code: 'E_WIFI' })
    expect(busy.written).toHaveLength(0)
  })

  test('a damaged answer is refused', async () => {
    const link = mock((l) => l.emit(RESULT, [1, 1, 0, 9]))
    await expect(provisionWifi(link, 'MyNet', 'password1', () => {}, fast)).rejects.toMatchObject({ message: expect.stringContaining('damaged') })
  })

  test('control characters and lengths are refused before anything is sent', async () => {
    for (const [ssid, password] of [['', 'password1'], ['x'.repeat(33), 'password1'], ['MyNet', 'short'], ['MyNet', 'p'.repeat(64)], ['My\nNet', 'password1'], ['MyNet', 'pass\u0000word1'], ['MyNet', 'pass\u007fword1']] as const) {
      const link = mock(() => {})
      await expect(provisionWifi(link, ssid, password, () => {}, fast)).rejects.toMatchObject({ code: 'E_WIFI' })
      expect(link.written).toHaveLength(0)
    }
    expect(wifiPacket('x'.repeat(32), 'p'.repeat(63))).toHaveLength(3 + 1 + 32 + 1 + 63)
  })

  test('packets carry a correct checksum and results are checked', () => {
    const packet = wifiPacket('MyNet', 'password1')
    const sum = [...packet.subarray(0, -1)].reduce((a, b) => (a + b) & 255, 0)
    expect(packet.at(-1)).toBe(sum)
    expect(packet[0]).toBe(1)
    expect(packet[1]).toBe(packet.length - 3)
    expect(parseResult(Uint8Array.of(1, 1, 0, 2))).toBe(true)
    expect(parseResult(Uint8Array.of(1, 1, 0, 3))).toBe(false)
    expect(parseResult(Uint8Array.of(1))).toBe(false)
  })
})

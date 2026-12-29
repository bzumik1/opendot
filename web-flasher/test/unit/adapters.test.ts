import { describe, expect, test } from 'vitest'
import { openUsb, findEndpoints } from '../../src/host/usb'
import { openSerial } from '../../src/host/serial'
import { openGatt } from '../../src/host/bluetooth'
import { LinkLost } from '../../src/core/stop'
import { SERVICE, STATE } from '../../src/core/improv'

const SOFT = new Set(['BufferOverrunError', 'FramingError', 'ParityError', 'BreakError'])
const named = (name: string): Error => Object.assign(new Error(name), { name })
const tick = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 5))

class Events {
  private readonly map = new Map<string, Set<(event: unknown) => void>>()
  addEventListener(type: string, listener: (event: unknown) => void): void {
    const set = this.map.get(type) ?? new Set()
    set.add(listener)
    this.map.set(type, set)
  }
  removeEventListener(type: string, listener: (event: unknown) => void): void {
    this.map.get(type)?.delete(listener)
  }
  fire(type: string, event: unknown): void {
    for (const listener of [...(this.map.get(type) ?? [])]) listener(event)
  }
  count(type: string): number {
    return this.map.get(type)?.size ?? 0
  }
}

const fastbootInterface = (over: Record<string, unknown> = {}) => ({
  interfaceNumber: 2,
  alternates: [
    {
      alternateSetting: 0,
      interfaceClass: 0xff,
      interfaceSubclass: 0x42,
      interfaceProtocol: 0x03,
      endpoints: [
        { type: 'bulk', direction: 'in', endpointNumber: 1 },
        { type: 'bulk', direction: 'out', endpointNumber: 2 },
      ],
      ...over,
    },
  ],
})

const fakeDevice = (over: Record<string, unknown> = {}) => {
  const log: string[] = []
  const device = {
    log,
    configuration: null as unknown,
    open: async () => void log.push('open'),
    selectConfiguration: async (n: number) => {
      log.push(`config ${n}`)
      device.configuration = { interfaces: [fastbootInterface()] }
    },
    claimInterface: async (n: number) => void log.push(`claim ${n}`),
    selectAlternateInterface: async () => void log.push('alt'),
    releaseInterface: async (n: number) => void log.push(`release ${n}`),
    close: async () => void log.push('close'),
    transferOut: async (_e: number, data: Uint8Array) => ({ status: 'ok', bytesWritten: data.length }),
    transferIn: async (_e: number, length: number) => ({ status: 'ok', data: new DataView(new Uint8Array(length).fill(7).buffer) }),
    ...over,
  }
  return device
}

const fakeUsb = (device: ReturnType<typeof fakeDevice>) => {
  const events = new Events()
  const requests: unknown[] = []
  const usb = Object.assign(events, {
    requestDevice: async (options: unknown) => {
      requests.push(options)
      return device
    },
  })
  return { usb: usb as unknown as USB, events, requests }
}

describe('WebUSB adapter', () => {
  test('asks for the right device, claims the fastboot interface and moves data', async () => {
    const device = fakeDevice()
    const { usb, requests, events } = fakeUsb(device)
    const pipe = await openUsb(usb)
    expect(requests).toEqual([{ filters: [{ vendorId: 0x18d1, productId: 0x4ee0 }] }])
    expect(device.log).toEqual(['open', 'config 1', 'claim 2'])
    await pipe.send(Uint8Array.of(1, 2, 3))
    expect([...(await pipe.receive(4))]).toEqual([7, 7, 7, 7])
    expect(events.count('disconnect')).toBe(1)
    await pipe.close()
    await pipe.close()
    expect(device.log.slice(-2)).toEqual(['release 2', 'close'])
    expect(events.count('disconnect')).toBe(0)
  })

  test('picks the interface class, subclass and protocol, and endpoints', () => {
    expect(() => findEndpoints({ configuration: { interfaces: [fastbootInterface({ interfaceProtocol: 1 })] } } as never)).toThrow('no fastboot interface')
    expect(() => findEndpoints({ configuration: { interfaces: [fastbootInterface({ endpoints: [] })] } } as never)).toThrow()
    expect(findEndpoints({ configuration: { interfaces: [fastbootInterface()] } } as never)).toMatchObject({ input: 1, output: 2, interfaceNumber: 2 })
  })

  test('a cancelled chooser and a claim held elsewhere give plain errors', async () => {
    const usb = Object.assign(new Events(), { requestDevice: async () => Promise.reject(named('NotFoundError')) }) as unknown as USB
    await expect(openUsb(usb)).rejects.toMatchObject({ code: 'E_CANCEL' })
    const device = fakeDevice({ claimInterface: async () => Promise.reject(named('NetworkError')) })
    await expect(openUsb(fakeUsb(device).usb)).rejects.toMatchObject({ code: 'E_USB', message: expect.stringContaining('Another program') })
    expect(device.log).toContain('close')
  })

  test('unplugging fails the transfer in flight with a lost link', async () => {
    const device = fakeDevice({ transferIn: () => new Promise(() => {}) })
    const { usb, events } = fakeUsb(device)
    const pipe = await openUsb(usb)
    const waiting = pipe.receive(64)
    events.fire('disconnect', { device: {} })
    await tick()
    events.fire('disconnect', { device })
    await expect(waiting).rejects.toBeInstanceOf(LinkLost)
    await expect(pipe.send(Uint8Array.of(1))).rejects.toBeInstanceOf(LinkLost)
  })

  test('short writes and error statuses are refused', async () => {
    const short = await openUsb(fakeUsb(fakeDevice({ transferOut: async () => ({ status: 'ok', bytesWritten: 1 }) })).usb)
    await expect(short.send(Uint8Array.of(1, 2))).rejects.toMatchObject({ code: 'E_USB' })
    const stall = await openUsb(fakeUsb(fakeDevice({ transferIn: async () => ({ status: 'stall' }) })).usb)
    await expect(stall.receive(8)).rejects.toMatchObject({ code: 'E_USB' })
    const gone = await openUsb(fakeUsb(fakeDevice({ transferOut: async () => Promise.reject(named('NetworkError')) })).usb)
    await expect(gone.send(Uint8Array.of(1))).rejects.toBeInstanceOf(LinkLost)
  })
})

const fakeSerial = (script: { chunks?: Uint8Array[]; readError?: Error; openError?: Error; stalled?: boolean } = {}) => {
  const written: Uint8Array[] = []
  const port = Object.assign(new Events(), {
    opened: null as unknown,
    closed: false,
    readable: null as ReadableStream<Uint8Array> | null,
    writable: null as WritableStream<Uint8Array> | null,
    open: async (options: unknown) => {
      if (script.openError) throw script.openError
      port.opened = options
      const queue = [...(script.chunks ?? [])]
      let failure = script.readError
      const make = (): ReadableStream<Uint8Array> =>
        new ReadableStream<Uint8Array>({
          async pull(controller) {
            await new Promise((resolve) => setTimeout(resolve, 1))
            if (queue.length) controller.enqueue(queue.shift() as Uint8Array)
            else if (failure) {
              const error = failure
              if (SOFT.has(error.name)) {
                failure = undefined
                port.readable = make()
              }
              controller.error(error)
            } else return new Promise(() => {})
          },
        })
      port.readable = make()
      port.writable = new WritableStream<Uint8Array>({ write: (chunk) => (script.stalled ? new Promise(() => {}) : void written.push(chunk.slice())) })
    },
    close: async () => {
      port.closed = true
    },
  })
  const serial = Object.assign(new Events(), { requestPort: async (options: unknown) => ((port as unknown as { options: unknown }).options = options, port) })
  return { serial: serial as unknown as Serial, port, written, events: serial }
}

describe('Web Serial adapter', () => {
  test('opens at 115200 with a large buffer, delivers data and writes in chunks', async () => {
    const { serial, port, written } = fakeSerial({ chunks: [Uint8Array.of(1, 2), Uint8Array.of(3)] })
    const link = await openSerial(serial)
    const got: number[] = []
    link.onData((data) => got.push(...data))
    await tick()
    await tick()
    expect(got).toEqual([1, 2, 3])
    expect(port.opened).toMatchObject({ baudRate: 115200, bufferSize: 1048576, flowControl: 'none' })
    expect((port as unknown as { options: unknown }).options).toEqual({ filters: [{ usbVendorId: 0x0525, usbProductId: 0xa4a7 }] })
    await link.send(new Uint8Array(10000).fill(9))
    expect(written.map((chunk) => chunk.length)).toEqual([4096, 4096, 1808])
    await link.close()
    expect(port.closed).toBe(true)
  })

  test('framing and overrun errors are survived, other errors mean a lost link', async () => {
    const soft = fakeSerial({ chunks: [Uint8Array.of(1)], readError: named('FramingError') })
    const link = await openSerial(soft.serial)
    let lost = 0
    link.onLost(() => lost++)
    await tick()
    expect(lost).toBe(0)
    await link.close()
    const hard = fakeSerial({ readError: named('NetworkError') })
    const second = await openSerial(hard.serial)
    const seen: number[] = []
    second.onLost(() => seen.push(1))
    await tick()
    expect(seen).toEqual([1])
    await expect(second.send(Uint8Array.of(1))).rejects.toMatchObject({ code: 'E_LINK' })
    await second.close()
  })

  test('a disconnect event reports a lost link once, but not while closing', async () => {
    const { serial, port } = fakeSerial()
    const link = await openSerial(serial)
    let lost = 0
    link.onLost(() => lost++)
    port.fire('disconnect', { target: port })
    port.fire('disconnect', { target: port })
    expect(lost).toBe(1)
    await link.close()
    const closing = fakeSerial()
    const other = await openSerial(closing.serial)
    let count = 0
    other.onLost(() => count++)
    const closed = other.close()
    closing.port.fire('disconnect', { target: closing.port })
    await closed
    expect(count).toBe(0)
  })

  test('nothing is written when the link was lost while the port was not ready', async () => {
    const { serial, port } = fakeSerial()
    const link = await openSerial(serial)
    const written: number[] = []
    let release = (): void => {}
    port.writable = new WritableStream<Uint8Array>({
      write: (chunk) => {
        written.push(chunk.length)
        return new Promise<void>((resolve) => {
          release = resolve
        })
      },
    })
    const first = link.send(Uint8Array.of(1))
    await tick()
    let asked = 0
    const second = link.send(Uint8Array.of(2, 3), () => void asked++)
    await tick()
    port.fire('disconnect', { target: port })
    release()
    await first
    await expect(second).rejects.toMatchObject({ code: 'E_LINK' })
    expect(asked).toBe(0)
    expect(written).toEqual([1])
  })

  test('a write that never ends does not keep the port from closing', async () => {
    const { serial, port } = fakeSerial({ stalled: true })
    const link = await openSerial(serial)
    void link.send(new Uint8Array(8192)).catch(() => {})
    await tick()
    await link.close()
    expect(port.closed).toBe(true)
    expect(port.writable?.locked).toBe(false)
  })

  test('a cancelled chooser and a busy port give plain errors', async () => {
    const cancelled = { requestPort: async () => Promise.reject(named('NotFoundError')), addEventListener() {}, removeEventListener() {} } as unknown as Serial
    await expect(openSerial(cancelled)).rejects.toMatchObject({ code: 'E_CANCEL' })
    await expect(openSerial(fakeSerial({ openError: named('InvalidStateError') }).serial)).rejects.toMatchObject({ code: 'E_SERIAL', message: expect.stringContaining('already open') })
  })
})

describe('Web Bluetooth adapter', () => {
  const fakeBluetooth = (over: { connect?: () => Promise<unknown> } = {}) => {
    const device = Object.assign(new Events(), { gatt: null as unknown })
    const characteristic = Object.assign(new Events(), {
      value: new DataView(Uint8Array.of(2).buffer),
      written: [] as Uint8Array[],
      notifying: false,
      readValue: async () => characteristic.value,
      startNotifications: async () => void (characteristic.notifying = true),
      writeValueWithResponse: async (data: Uint8Array) => void characteristic.written.push(new Uint8Array(data)),
    })
    const server: { connected: boolean; connect: () => Promise<unknown>; disconnect: () => void; getPrimaryService: () => Promise<unknown> } = {
      connected: true,
      connect: over.connect ?? (async () => server),
      disconnect: () => void (server.connected = false),
      getPrimaryService: async () => ({ getCharacteristic: async () => characteristic }),
    }
    device.gatt = server
    const requests: unknown[] = []
    const bluetooth = { requestDevice: async (options: unknown) => (requests.push(options), device) } as unknown as Bluetooth
    return { bluetooth, device, characteristic, server, requests }
  }

  test('asks for the Improv service by name, reads, subscribes and writes', async () => {
    const { bluetooth, characteristic, requests, server } = fakeBluetooth()
    const link = await openGatt(bluetooth)
    expect(requests).toEqual([{ filters: [{ services: [SERVICE], namePrefix: 'OpenDot' }], optionalServices: [SERVICE] }])
    expect([...(await link.read(STATE))]).toEqual([2])
    const seen: number[] = []
    await link.subscribe(STATE, (data) => seen.push(data[0] as number))
    expect(characteristic.notifying).toBe(true)
    characteristic.fire('characteristicvaluechanged', {})
    expect(seen).toEqual([2])
    await link.write(STATE, Uint8Array.of(5, 6))
    expect([...(characteristic.written[0] ?? [])]).toEqual([5, 6])
    await link.close()
    expect(server.connected).toBe(false)
    expect(characteristic.count('characteristicvaluechanged')).toBe(0)
  })

  test('a lost link and a failing connect are reported', async () => {
    const { bluetooth, device } = fakeBluetooth()
    const link = await openGatt(bluetooth)
    let lost = 0
    link.onLost(() => lost++)
    device.fire('gattserverdisconnected', {})
    expect(lost).toBe(1)
    await expect(openGatt(fakeBluetooth({ connect: async () => Promise.reject(new Error('x')) }).bluetooth)).rejects.toMatchObject({ code: 'E_BLUETOOTH' })
    const cancelled = { requestDevice: async () => Promise.reject(named('NotFoundError')) } as unknown as Bluetooth
    await expect(openGatt(cancelled)).rejects.toMatchObject({ code: 'E_CANCEL' })
  })
})

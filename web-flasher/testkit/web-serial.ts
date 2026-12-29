export interface SerialModel {
  browser: 'firefox' | 'chrome'
  serialNumber: boolean
  window?: number
  after?: (ms: number, run: () => void) => void
  now?: () => number
}

export interface MockSerial {
  serial: Serial
  plug(): void
  power(): void
  unplug(): void
  allow(): boolean
  block(): void
  pick(): boolean
  cancel(): void
  calls(): { requests: number; getPorts: number; listeners: number; opens: number }
  asking(): boolean
  written(): number[]
  images(): number[][]
}

export const mockSerial = (model: SerialModel): MockSerial => {
  const after = model.after ?? ((ms: number, run: () => void) => void setTimeout(run, ms))
  const now = model.now ?? (() => Date.now())
  const window = model.window ?? 570
  const boot = 5000
  let powered = 0
  const target = new EventTarget()
  const calls = { requests: 0, getPorts: 0, listeners: 0, opens: 0 }
  const written: number[] = []
  const images: number[][] = []
  let granted = false
  let present: Device | null = null
  let last: Device | null = null
  let clicked = -Infinity
  let pending: { resolve: (port: unknown) => void; reject: (error: unknown) => void; listed: Device | null } | null = null

  interface Device {
    port: EventTarget & Record<string, unknown>
    greeted: boolean
    controller: ReadableStreamDefaultController<Uint8Array> | null
  }

  const loader = (reply: (bytes: number[]) => void, device: Device) => {
    let got: number[] = []
    let stage = 0
    let size = 0
    const take = (count: number): number[] | null => {
      if (got.length < count) return null
      const out = got.slice(0, count)
      got = got.slice(count)
      return out
    }
    const word = (bytes: number[]): number => bytes.reduce((sum, byte) => sum * 256 + byte, 0)
    return (bytes: Uint8Array): void => {
      for (const byte of bytes) got.push(byte)
      for (;;) {
        if (stage === 0) {
          const next = take(1)
          if (!next) return
          if (next[0] !== 0xa0) continue
          device.greeted = true
          reply([0x5f])
          stage = 1
        } else if (stage <= 4) {
          const next = take(1)
          if (!next) return
          if (next[0] === 0xa0 && stage === 1) continue
          reply([stage === 4 ? 0xd7 : ~(next[0] as number) & 0xff])
          stage += 1
        } else if (stage <= 7) {
          const next = take(4)
          if (!next) return
          if (stage === 6) size = word(next)
          reply(stage === 7 ? [...next, 0, 0] : next)
          stage += 1
        } else if (stage === 8) {
          const next = take(size)
          if (!next) return
          images.push(next)
          let sum = 0
          for (let at = 0; at < next.length; at += 2) sum ^= (next[at] as number) | ((next[at + 1] ?? 0) << 8)
          reply([sum >> 8, sum & 0xff, 0, 0])
          stage = 9
        } else if (stage === 9) {
          if (!take(1)) return
          reply([0xd5])
          stage = 10
        } else {
          const next = take(4)
          if (!next) return
          reply([0xff, 0xff, 0xff, 0xff, 0, 0])
        }
      }
    }
  }

  const fire = (type: string, device: Device): void => {
    device.port.dispatchEvent(new Event(type))
    const event = new Event(type)
    Object.defineProperty(event, 'target', { value: device.port })
    target.dispatchEvent(event)
  }

  const make = (): Device => {
    const port = new EventTarget() as Device['port']
    const device: Device = { port, greeted: false, controller: null }
    port.readable = null
    port.writable = null
    port.getInfo = () => ({ usbVendorId: 0x0e8d, usbProductId: 0x2000 })
    port.open = async (): Promise<void> => {
      calls.opens += 1
      if (present !== device) throw new DOMException('Failed to open serial port.', 'NetworkError')
      if (port.readable) throw new DOMException('The port is already open.', 'InvalidStateError')
      port.readable = new ReadableStream<Uint8Array>({
        start: (controller) => {
          device.controller = controller
        },
      })
      const take = loader((bytes) => device.controller?.enqueue(Uint8Array.from(bytes)), device)
      port.writable = new WritableStream<Uint8Array>({
        write: (chunk) => {
          if (present !== device) throw new DOMException('The device has been lost.', 'NetworkError')
          for (const byte of chunk) written.push(byte)
          take(chunk)
        },
      })
    }
    port.close = async (): Promise<void> => {
      port.readable = null
      port.writable = null
    }
    return device
  }

  const unplug = (): void => {
    powered += 1
    const device = present
    if (!device) return
    present = null
    if (model.browser === 'chrome' && !model.serialNumber) granted = false
    try {
      device.controller?.error(new DOMException('The device has been lost.', 'NetworkError'))
    } catch {
      device.controller = null
    }
    fire('disconnect', device)
  }

  const power = (): void => {
    unplug()
    const mine = powered
    after(boot, () => mine === powered && plug())
  }

  const plug = (): void => {
    unplug()
    const device = make()
    present = device
    last = device
    if (granted) after(0, () => present === device && fire('connect', device))
    after(window, () => {
      if (present === device && !device.greeted) unplug()
    })
  }

  const serial = Object.assign(target, {
    requestPort: (): Promise<unknown> => {
      calls.requests += 1
      if (now() - clicked > 5000) return Promise.reject(new DOMException('Must be handling a user gesture.', 'SecurityError'))
      if (pending) return Promise.reject(new DOMException('A request is open.', 'InvalidStateError'))
      return new Promise((resolve, reject) => {
        pending = { resolve, reject, listed: present }
      })
    },
    getPorts: async (): Promise<unknown[]> => {
      calls.getPorts += 1
      const listed = model.browser === 'firefox' ? last : present
      return granted && listed ? [listed.port] : []
    },
  })
  const add = serial.addEventListener.bind(serial)
  serial.addEventListener = (type: string, listener: EventListenerOrEventListenerObject | null): void => {
    calls.listeners += 1
    add(type, listener)
  }

  if (typeof document === 'undefined') clicked = Infinity
  else document.addEventListener('click', () => (clicked = now()), true)

  const settle = (port: unknown): void => {
    const request = pending
    pending = null
    if (!request) return
    if (port) request.resolve(port)
    else request.reject(new DOMException('No port selected by the user.', 'NotFoundError'))
  }

  return {
    serial: serial as unknown as Serial,
    plug,
    power,
    unplug,
    allow: () => {
      if (model.browser !== 'firefox' || !pending?.listed) return false
      granted = true
      settle(pending.listed.port)
      return true
    },
    block: () => settle(null),
    pick: () => {
      if (model.browser !== 'chrome' || !pending || !present) return false
      granted = true
      settle(present.port)
      return true
    },
    cancel: () => settle(null),
    calls: () => ({ ...calls }),
    asking: () => pending !== null,
    written: () => written.slice(),
    images: () => images.slice(),
  }
}

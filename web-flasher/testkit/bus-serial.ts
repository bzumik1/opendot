import type { Arrival, Bus } from './usb-bus'

export interface Hand {
  click(): void
  asking(): boolean
  offered(): { usbVendorId: number; usbProductId: number }[]
  pick(at?: number): boolean
  cancel(): void
}

export type BusSerial = Serial & { hand: Hand }

export const busSerial = (bus: Bus, { allowed }: { allowed: 'all' | 'none' }): BusSerial => {
  interface Known {
    arrival: Arrival
    port: EventTarget & Record<string, unknown>
    granted: boolean
    opened: boolean
    controller: ReadableStreamDefaultController<Uint8Array> | null
  }

  const target = new EventTarget()
  const present = new Map<number, Known>()
  const lasting = new Set<string>()
  let clicked = -Infinity
  let listed = false
  let watched = false
  let request: { filters: SerialPortFilter[]; resolve: (port: unknown) => void; reject: (error: unknown) => void } | null = null

  const keyOf = ({ vendorId, productId, serialNumber }: Arrival): string => `${vendorId}:${productId}:${serialNumber}`
  const lost = (): DOMException => new DOMException('The device has been lost.', 'NetworkError')

  const fire = (type: string, known: Known): void => {
    known.port.dispatchEvent(new Event(type))
    const event = new Event(type)
    Object.defineProperty(event, 'target', { value: known.port })
    target.dispatchEvent(event)
  }

  const make = (arrival: Arrival): Known => {
    const port = new EventTarget() as Known['port']
    const known: Known = { arrival, port, granted: allowed === 'all' || lasting.has(keyOf(arrival)), opened: false, controller: null }
    const here = (): boolean => present.get(arrival.id) === known
    port.readable = null
    port.writable = null
    port.getInfo = () => ({ usbVendorId: arrival.vendorId, usbProductId: arrival.productId })
    port.open = async (): Promise<void> => {
      if (known.opened) throw new DOMException('The port is already open.', 'InvalidStateError')
      if (!here()) throw new DOMException('Failed to open serial port.', 'NetworkError')
      known.opened = true
      const readable = new ReadableStream<Uint8Array>({
        start: (controller) => {
          known.controller = controller
        },
      })
      try {
        await bus.open(arrival.id)
      } catch {
        known.opened = false
        known.controller = null
        throw new DOMException('Failed to open serial port.', 'NetworkError')
      }
      port.readable = readable
      port.writable = new WritableStream<Uint8Array>({
        write: async (chunk) => {
          if (!here()) throw lost()
          await bus.write(arrival.id, chunk.slice()).catch(() => {
            throw lost()
          })
        },
      })
    }
    port.close = async (): Promise<void> => {
      if (!known.opened) throw new DOMException('The port is already closed.', 'InvalidStateError')
      const streams = [port.readable, port.writable] as ({ locked: boolean } | null)[]
      if (streams.some((stream) => stream?.locked)) throw new TypeError('Cannot cancel a locked stream')
      known.opened = false
      known.controller = null
      port.readable = null
      port.writable = null
      if (here()) await bus.close(arrival.id)
    }
    return known
  }

  const fits = ({ arrival }: Known, filters: SerialPortFilter[]): boolean =>
    filters.length === 0 ||
    filters.some(({ usbVendorId, usbProductId }) => usbVendorId === arrival.vendorId && (usbProductId ?? arrival.productId) === arrival.productId)

  const choices = (): Known[] => [...present.values()].filter((known) => request !== null && fits(known, request.filters))

  const listening = bus.listen({
    arrive: (arrival) => {
      if (present.has(arrival.id)) return
      const known = make(arrival)
      present.set(arrival.id, known)
      if (watched && listed && known.granted) fire('connect', known)
    },
    leave: (id) => {
      const known = present.get(id)
      if (!known) return
      present.delete(id)
      try {
        known.controller?.error(lost())
      } catch {
        known.controller = null
      }
      if (known.granted) fire('disconnect', known)
    },
    data: (id, bytes) => present.get(id)?.controller?.enqueue(bytes),
  })
  if (listening) void listening.then(() => (listed = true))
  else listed = true

  if (typeof document !== 'undefined') document.addEventListener('click', () => (clicked = performance.now()), true)

  const serial = Object.assign(target, {
    requestPort: ({ filters = [] }: SerialPortRequestOptions = {}): Promise<unknown> => {
      if (performance.now() - clicked > 5000) return Promise.reject(new DOMException('Must be handling a user gesture to show a permission request.', 'SecurityError'))
      if (request) return Promise.reject(new DOMException('A request is open.', 'InvalidStateError'))
      return new Promise((resolve, reject) => {
        request = { filters, resolve, reject }
      })
    },
    getPorts: async (): Promise<unknown[]> => {
      watched = true
      await listening
      return [...present.values()].filter((known) => known.granted).map((known) => known.port)
    },
    hand: {
      click: () => {
        clicked = performance.now()
      },
      asking: () => request !== null,
      offered: () => choices().map(({ arrival }) => ({ usbVendorId: arrival.vendorId, usbProductId: arrival.productId })),
      pick: (at = 0) => {
        const known = choices()[at]
        if (!known) return false
        known.granted = true
        if (known.arrival.serialNumber !== null) lasting.add(keyOf(known.arrival))
        request?.resolve(known.port)
        request = null
        return true
      },
      cancel: () => {
        request?.reject(new DOMException('No port selected by the user.', 'NotFoundError'))
        request = null
      },
    } satisfies Hand,
  })
  return serial as unknown as BusSerial
}

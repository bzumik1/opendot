import type { UsbPipe } from '../core/fastboot'
import { LinkLost, Stop } from '../core/stop'

export const VENDOR = 0x18d1
export const PRODUCT = 0x4ee0

const name = (error: unknown): string => (error instanceof DOMException || error instanceof Error ? error.name : '')

const fromError = (error: unknown): Error => {
  if (error instanceof Stop) return error
  const kind = name(error)
  if (kind === 'NetworkError' || kind === 'NotFoundError' || kind === 'InvalidStateError') {
    return new LinkLost('The USB cable to the Echo was disconnected.')
  }
  if (kind === 'SecurityError' || kind === 'AccessDeniedError') {
    return new Stop('E_USB', 'The browser is not allowed to use this USB device. On Windows the WinUSB driver is needed; on Linux a udev rule.')
  }
  return new Stop('E_USB', `The USB transfer failed${kind ? ` (${kind})` : ''}.`)
}

interface Endpoints {
  interfaceNumber: number
  alternate: number
  input: number
  output: number
}

export const findEndpoints = (device: USBDevice): Endpoints => {
  for (const found of device.configuration?.interfaces ?? []) {
    for (const alternate of found.alternates) {
      if (alternate.interfaceClass !== 0xff || alternate.interfaceSubclass !== 0x42 || alternate.interfaceProtocol !== 0x03) continue
      const input = alternate.endpoints.find((endpoint) => endpoint.type === 'bulk' && endpoint.direction === 'in')
      const output = alternate.endpoints.find((endpoint) => endpoint.type === 'bulk' && endpoint.direction === 'out')
      if (input && output) {
        return {
          interfaceNumber: found.interfaceNumber,
          alternate: alternate.alternateSetting,
          input: input.endpointNumber,
          output: output.endpointNumber,
        }
      }
    }
  }
  throw new Stop('E_USB', 'This USB device has no fastboot interface.')
}

export const openUsb = async (usb: USB): Promise<UsbPipe> => {
  let device: USBDevice
  try {
    device = await usb.requestDevice({ filters: [{ vendorId: VENDOR, productId: PRODUCT }] })
  } catch (error) {
    if (name(error) === 'NotFoundError') throw new Stop('E_CANCEL', 'No USB device was chosen.')
    throw fromError(error)
  }
  let lost = false
  let fail: (error: Error) => void = () => {}
  const gone = new Promise<never>((_, reject) => {
    fail = reject
  })
  gone.catch(() => {})
  const onDisconnect = (event: Event): void => {
    if ((event as USBConnectionEvent).device !== device) return
    lost = true
    fail(new LinkLost('The USB cable to the Echo was disconnected.'))
  }
  usb.addEventListener('disconnect', onDisconnect)
  const forget = (): void => usb.removeEventListener('disconnect', onDisconnect)
  let endpoints: Endpoints
  let claimed = false
  try {
    await device.open()
    if (device.configuration === null) await device.selectConfiguration(1)
    endpoints = findEndpoints(device)
    await device.claimInterface(endpoints.interfaceNumber)
    claimed = true
    if (endpoints.alternate !== 0) await device.selectAlternateInterface(endpoints.interfaceNumber, endpoints.alternate)
  } catch (error) {
    forget()
    if (claimed) await device.releaseInterface(endpoints!.interfaceNumber).catch(() => {})
    await device.close().catch(() => {})
    if (error instanceof Stop) throw error
    if (name(error) === 'NetworkError') {
      throw new Stop('E_USB', 'Another program holds the Echo\'s USB port. Close it and try again.')
    }
    throw fromError(error)
  }
  const live = <T>(work: Promise<T>): Promise<T> => Promise.race([work, gone])
  let closed = false
  return {
    send: async (data) => {
      if (lost) throw new LinkLost('The USB cable to the Echo was disconnected.')
      try {
        const result = await live(device.transferOut(endpoints.output, data as BufferSource))
        if (result.status !== 'ok' || result.bytesWritten !== data.length) throw new Stop('E_USB', 'The USB transfer to the Echo failed.')
      } catch (error) {
        throw fromError(error)
      }
    },
    receive: async (length) => {
      if (lost) throw new LinkLost('The USB cable to the Echo was disconnected.')
      try {
        const result = await live(device.transferIn(endpoints.input, length))
        if (result.status !== 'ok' || !result.data) throw new Stop('E_USB', 'The USB transfer from the Echo failed.')
        return new Uint8Array(result.data.buffer, result.data.byteOffset, result.data.byteLength).slice()
      } catch (error) {
        throw fromError(error)
      }
    },
    close: async () => {
      if (closed) return
      closed = true
      forget()
      await device.releaseInterface(endpoints.interfaceNumber).catch(() => {})
      await device.close().catch(() => {})
    },
  }
}

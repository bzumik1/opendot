import type { Port } from '../core/od1'
import { Stop } from '../core/stop'

export const VENDOR = 0x0525
export const PRODUCT = 0xa4a7
const CHUNK = 4096
const BUFFER = 1048576
const SOFT = new Set(['BufferOverrunError', 'FramingError', 'ParityError', 'BreakError'])

const name = (error: unknown): string => (error instanceof DOMException || error instanceof Error ? error.name : '')

export const openSerial = async (serial: Serial): Promise<Port> => {
  let port: SerialPort
  try {
    port = await serial.requestPort({ filters: [{ usbVendorId: VENDOR, usbProductId: PRODUCT }] })
  } catch (error) {
    if (name(error) === 'NotFoundError') throw new Stop('E_CANCEL', 'No serial port was chosen.')
    throw new Stop('E_SERIAL', 'The browser could not offer the serial port.')
  }
  return openPort(serial, port)
}

export const openPort = async (serial: Serial, port: SerialPort): Promise<Port> => {
  try {
    await port.open({ baudRate: 115200, bufferSize: BUFFER, dataBits: 8, stopBits: 1, parity: 'none', flowControl: 'none' })
  } catch (error) {
    if (name(error) === 'InvalidStateError') throw new Stop('E_SERIAL', 'This serial port is already open in another program or tab.')
    throw new Stop('E_SERIAL', 'The serial port could not be opened. Another program may hold it.')
  }
  const listeners: ((data: Uint8Array) => void)[] = []
  const lostListeners: (() => void)[] = []
  let closing = false
  let lost = false
  let sending = 0
  let reader: ReadableStreamDefaultReader<Uint8Array> | null = null
  let writer: WritableStreamDefaultWriter<Uint8Array> | null = null
  const markLost = (): void => {
    if (closing || lost) return
    lost = true
    for (const listener of lostListeners) listener()
  }
  const onDisconnect = (event: Event): void => {
    if (event.target === port) markLost()
  }
  port.addEventListener('disconnect', onDisconnect)
  serial.addEventListener('disconnect', onDisconnect)
  const loop = (async (): Promise<void> => {
    while (!closing && port.readable) {
      reader = port.readable.getReader()
      try {
        for (;;) {
          const { value, done } = await reader.read()
          if (done) break
          if (value && value.length > 0) for (const listener of listeners) listener(value)
        }
      } catch (error) {
        if (!SOFT.has(name(error))) {
          markLost()
          return
        }
      } finally {
        reader.releaseLock()
        reader = null
      }
      if (closing) return
      if (!port.readable) {
        markLost()
        return
      }
    }
    markLost()
  })()
  return {
    send: async (data, ready) => {
      if (lost || closing) throw new Stop('E_LINK', 'The serial connection to the Echo was lost.')
      if (!port.writable) throw new Stop('E_LINK', 'The serial connection to the Echo was lost.')
      const out = (writer ??= port.writable.getWriter())
      const broke = (): never => {
        markLost()
        throw new Stop('E_LINK', 'The serial connection to the Echo was lost.')
      }
      sending += 1
      try {
        for (let at = 0; at < data.length; at += CHUNK) {
          await out.ready.catch(broke)
          if (lost || closing) broke()
          ready?.()
          await out.write(data.subarray(at, at + CHUNK)).catch(broke)
        }
      } finally {
        sending -= 1
      }
    },
    onData: (listener) => {
      listeners.push(listener)
    },
    onLost: (listener) => {
      lostListeners.push(listener)
      if (lost) listener()
    },
    close: async () => {
      if (closing) return
      closing = true
      const stuck = sending > 0
      if (stuck) void writer?.abort().catch(() => {})
      port.removeEventListener('disconnect', onDisconnect)
      serial.removeEventListener('disconnect', onDisconnect)
      await (reader as ReadableStreamDefaultReader<Uint8Array> | null)?.cancel().catch(() => {})
      await loop.catch(() => {})
      if (writer) {
        if (!stuck) await writer.close().catch(() => {})
        writer.releaseLock()
        writer = null
      }
      await port.close().catch(() => {})
    },
  }
}

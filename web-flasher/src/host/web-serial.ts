import type { Hands, Permission } from '../core/contact'
import { openPort } from './serial'

export const LOADER = { usbVendorId: 0x0e8d, usbProductId: 0x2000 }

const isLoader = (port: SerialPort): boolean => {
  const info = port.getInfo()
  return info.usbVendorId === LOADER.usbVendorId && info.usbProductId === LOADER.usbProductId
}

export const webSerial = (serial: Serial): Hands<SerialPort> => {
  let permission: Permission = 'unknown'
  let pending: Promise<SerialPort | null> | null = null

  const ask = async (): Promise<SerialPort | null> => {
    const before = permission
    permission = 'asking'
    try {
      const port = await serial.requestPort({ filters: [LOADER] })
      if (permission === 'asking') permission = before === 'lasting' ? 'lasting' : 'allowed'
      return port
    } catch {
      if (permission === 'asking') permission = before
      return null
    } finally {
      pending = null
    }
  }

  return {
    permission: () => permission,
    request: () => (pending ??= ask()),
    arrivals: (listener) => {
      const onConnect = (event: Event): void => {
        const port = event.target as SerialPort
        if (!isLoader(port)) return
        permission = 'lasting'
        listener(port)
      }
      serial.addEventListener('connect', onConnect)
      void serial.getPorts().catch(() => {})
      return () => serial.removeEventListener('connect', onConnect)
    },
    open: (port) => openPort(serial, port),
    forget: () => {
      permission = 'lost'
    },
  }
}

import { SERVICE, type GattLink } from '../core/improv'
import { Stop } from '../core/stop'

const name = (error: unknown): string => (error instanceof DOMException || error instanceof Error ? error.name : '')

export const openGatt = async (bluetooth: Bluetooth): Promise<GattLink> => {
  let device: BluetoothDevice
  try {
    device = await bluetooth.requestDevice({
      filters: [{ services: [SERVICE], namePrefix: 'OpenDot' }],
      optionalServices: [SERVICE],
    })
  } catch (error) {
    if (name(error) === 'NotFoundError') throw new Stop('E_CANCEL', 'No Bluetooth device was chosen.')
    throw new Stop('E_BLUETOOTH', 'The browser could not offer Bluetooth devices.')
  }
  const server = device.gatt
  if (!server) throw new Stop('E_BLUETOOTH', 'This device has no Bluetooth connection to open.')
  const lostListeners: (() => void)[] = []
  const onGone = (): void => {
    for (const listener of lostListeners) listener()
  }
  device.addEventListener('gattserverdisconnected', onGone)
  const characteristics = new Map<string, BluetoothRemoteGATTCharacteristic>()
  const detach: (() => void)[] = []
  let service: BluetoothRemoteGATTService
  try {
    await server.connect()
    service = await server.getPrimaryService(SERVICE)
  } catch {
    device.removeEventListener('gattserverdisconnected', onGone)
    server.disconnect()
    throw new Stop('E_BLUETOOTH', 'The Echo did not accept a Bluetooth connection.')
  }
  const characteristic = async (uuid: string): Promise<BluetoothRemoteGATTCharacteristic> => {
    const known = characteristics.get(uuid)
    if (known) return known
    const found = await service.getCharacteristic(uuid)
    characteristics.set(uuid, found)
    return found
  }
  const wrap = async <T>(work: () => Promise<T>): Promise<T> => {
    try {
      return await work()
    } catch (error) {
      if (error instanceof Stop) throw error
      throw new Stop('E_LINK', 'The Bluetooth connection was lost.')
    }
  }
  return {
    read: (uuid) =>
      wrap(async () => {
        const value = await (await characteristic(uuid)).readValue()
        return new Uint8Array(value.buffer, value.byteOffset, value.byteLength).slice()
      }),
    subscribe: (uuid, listener) =>
      wrap(async () => {
        const target = await characteristic(uuid)
        const handler = (): void => {
          const value = target.value
          if (value) listener(new Uint8Array(value.buffer, value.byteOffset, value.byteLength).slice())
        }
        target.addEventListener('characteristicvaluechanged', handler)
        detach.push(() => target.removeEventListener('characteristicvaluechanged', handler))
        await target.startNotifications()
      }),
    write: (uuid, data) =>
      wrap(async () => {
        await (await characteristic(uuid)).writeValueWithResponse(data as BufferSource)
      }),
    onLost: (listener) => {
      lostListeners.push(listener)
    },
    close: async () => {
      for (const undo of detach) undo()
      device.removeEventListener('gattserverdisconnected', onGone)
      if (server.connected) server.disconnect()
    },
  }
}

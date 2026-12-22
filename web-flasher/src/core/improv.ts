import { concat, utf8, type Bytes } from './bytes'
import { Stop } from './stop'

export const SERVICE = '00467768-6228-2272-4663-277478268000'
export const STATE = '00467768-6228-2272-4663-277478268001'
export const ERROR = '00467768-6228-2272-4663-277478268002'
export const COMMAND = '00467768-6228-2272-4663-277478268003'
export const RESULT = '00467768-6228-2272-4663-277478268004'

export const STATES: Record<number, string> = {
  1: 'authorization',
  2: 'authorized',
  3: 'provisioning',
  4: 'provisioned',
}

const ERRORS: Record<number, string> = {
  1: 'The Echo did not understand the request.',
  2: 'The Echo does not know this command.',
  3: 'The Echo could not join this Wi-Fi. Check the name and the password.',
  4: 'Press the action button on the Echo first, then try again.',
}

const checksum = (data: Uint8Array): number => data.reduce((sum, byte) => (sum + byte) & 0xff, 0)

const field = (value: string, least: number, most: number, what: string): Bytes => {
  const data = utf8(value)
  if (data.length < least || data.length > most) throw new Stop('E_WIFI', `${what} must have ${least} to ${most} bytes.`)
  if (/[\u0000-\u001f\u007f-\u009f]/.test(value)) throw new Stop('E_WIFI', `${what} holds a control character.`)
  return concat(Uint8Array.of(data.length), data)
}

export const wifiPacket = (ssid: string, password: string): Bytes => {
  const payload = concat(field(ssid, 1, 32, 'The Wi-Fi name'), field(password, 8, 63, 'The Wi-Fi password'))
  const body = concat(Uint8Array.of(1, payload.length), payload)
  return concat(body, Uint8Array.of(checksum(body)))
}

export const parseResult = (data: Uint8Array): boolean =>
  data.length >= 3 && data[0] === 1 && data[1] === data.length - 3 && checksum(data.subarray(0, -1)) === data[data.length - 1]

export interface GattLink {
  read(uuid: string): Promise<Uint8Array>
  subscribe(uuid: string, listener: (data: Uint8Array) => void): Promise<void>
  write(uuid: string, data: Bytes): Promise<void>
  onLost(listener: () => void): void
  close(): Promise<void>
}

export const provisionWifi = async (
  link: GattLink,
  ssid: string,
  password: string,
  onState: (state: string) => void,
  limits = { authorize: 300000, connect: 60000 },
): Promise<void> => {
  const packet = wifiPacket(ssid, password)
  let state = 0
  let wake: () => void = () => {}
  let failure: Error | null = null
  let done = false
  const note = (next: number): void => {
    state = next
    onState(STATES[next] ?? 'unknown')
    wake()
  }
  link.onLost(() => {
    failure = new Stop('E_LINK', 'The Bluetooth connection was lost.')
    wake()
  })
  const until = async (ready: () => boolean, limit: number, message: string): Promise<void> => {
    const end = Date.now() + limit
    while (!ready()) {
      if (failure) throw failure
      const left = end - Date.now()
      if (left <= 0) throw new Stop('E_TIMEOUT', message)
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, left)
        wake = () => {
          clearTimeout(timer)
          resolve()
        }
      })
    }
  }
  try {
    await link.subscribe(STATE, (data) => note(data[0] ?? 0))
    await link.subscribe(ERROR, (data) => {
      const code = data[0] ?? 0
      if (code !== 0) failure = new Stop('E_WIFI', ERRORS[code] ?? 'The Echo reported an unknown error.')
      wake()
    })
    await link.subscribe(RESULT, (data) => {
      if (parseResult(data)) done = true
      else failure = new Stop('E_WIFI', 'The Echo sent a damaged answer.')
      wake()
    })
    note((await link.read(STATE))[0] ?? 0)
    if (state === 1) await until(() => state !== 1, limits.authorize, 'The action button was not pressed in time.')
    if (state !== 2 && state !== 4) throw new Stop('E_WIFI', 'The Echo is busy with another request.')
    await link.write(COMMAND, packet)
    await until(() => done, limits.connect, 'The Echo did not report a Wi-Fi connection in time.')
  } finally {
    packet.fill(0)
    await link.close()
  }
}

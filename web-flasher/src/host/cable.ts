import type { Port } from '../core/od1'
import type { Plan } from '../core/plan'
import { LinkLost } from '../core/stop'
import type { Cable, Stage } from '../core/web/parts'
import { openPort } from './serial'
import { webSerial } from './web-serial'

const APPEARS: Record<Stage, number> = { loader: 5000, installer: 15000, opendot: 30000 }
const RETRY = 500
const SEND_LIMIT = 20000

const limited = (port: Port): Port => ({
  ...port,
  send: (data, ready) =>
    new Promise((resolve, reject) => {
      let late = false
      const stuck = (): LinkLost => new LinkLost('The Echo stopped taking data from the cable.')
      const timer = setTimeout(() => {
        late = true
        reject(stuck())
      }, SEND_LIMIT)
      const check = (): void => {
        if (late) throw stuck()
        ready?.()
      }
      void port.send(data, check).then(resolve, reject).finally(() => clearTimeout(timer))
    }),
})

export const filterOf = (rules: Plan, stage: Stage): { usbVendorId: number; usbProductId: number } => {
  if (stage === 'opendot') return { usbVendorId: rules.device.serial.vendor, usbProductId: rules.device.serial.product }
  const { vendorId, productId } = rules.usb[stage]
  return { usbVendorId: vendorId, usbProductId: productId }
}

export const webCable = (serial: Serial, rules: Plan): Cable<SerialPort> => {
  const present = async (stage: Stage): Promise<SerialPort[]> => {
    const wanted = filterOf(rules, stage)
    return (await serial.getPorts()).filter((port) => {
      const { usbVendorId, usbProductId } = port.getInfo()
      const gone = (port as { connected?: boolean }).connected === false
      return usbVendorId === wanted.usbVendorId && usbProductId === wanted.usbProductId && !gone
    })
  }

  const moment = (ms: number): Promise<void> =>
    new Promise((resolve) => {
      const end = (): void => {
        clearTimeout(timer)
        serial.removeEventListener('connect', end)
        resolve()
      }
      const timer = setTimeout(end, ms)
      serial.addEventListener('connect', end)
    })

  const until = async <T>(limit: number, attempt: () => Promise<T | null>): Promise<T | null> => {
    const end = performance.now() + limit
    for (;;) {
      const found = await attempt()
      if (found !== null) return found
      const left = end - performance.now()
      if (left <= 0) return null
      await moment(Math.min(RETRY, left))
    }
  }

  return {
    factory: webSerial(serial),
    allowed: async (stage) => (await until(APPEARS[stage], async () => ((await present(stage)).length > 0 ? true : null))) !== null,
    ask: async (stage) => {
      try {
        await serial.requestPort({ filters: [filterOf(rules, stage)] })
        return true
      } catch {
        return false
      }
    },
    next: async (stage, limit) => {
      let refused: unknown = null
      const port = await until(limit, async (): Promise<Port | null> => {
        for (const found of (await present(stage)).reverse()) {
          try {
            return limited(await openPort(serial, found))
          } catch (error) {
            refused = error
          }
        }
        return null
      })
      if (port) return port
      throw refused ?? new LinkLost('The Echo did not come back on the cable in time.')
    },
  }
}

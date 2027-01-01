import type { Page } from '@playwright/test'
import { busSerial, type BusSerial, type Hand } from '../testkit/bus-serial'
import { factory } from '../testkit/setup'
import type { Arrival, Bus } from '../testkit/usb-bus'
import { usbEcho, type EchoOptions, type SimulatedEcho } from '../testkit/usb-echo'
import { Bench } from './bench'

interface Wired {
  __bus?: {
    arrive(arrival: Arrival): void
    leave(id: number): void
    data(id: number, text: string): void
  }
  __serial: BusSerial
  __busListen(): Promise<void>
  __busOpen(id: number): Promise<void>
  __busWrite(id: number, text: string): Promise<void>
  __busClose(id: number): Promise<void>
}

export interface PluggedOptions extends EchoOptions {
  allowed?: 'all' | 'none'
}

export interface Plugged {
  echo: SimulatedEcho
  asking(): Promise<boolean>
  offered(): Promise<ReturnType<Hand['offered']>>
  pick(at?: number): Promise<boolean>
  cancel(): Promise<void>
}

const pageBus = (): Bus => {
  const w = window as unknown as Wired
  return {
    listen: (listener) => {
      w.__bus = {
        arrive: listener.arrive,
        leave: listener.leave,
        data: (id, text) => listener.data(id, Uint8Array.from(atob(text), (char) => char.charCodeAt(0))),
      }
      return w.__busListen()
    },
    open: (id) => w.__busOpen(id),
    write: (id, bytes) => {
      let text = ''
      for (const byte of bytes) text += String.fromCharCode(byte)
      return w.__busWrite(id, btoa(text))
    },
    close: (id) => w.__busClose(id),
  }
}

export const plugged = async (page: Page, { allowed = 'none', ...options }: PluggedOptions = {}): Promise<Plugged> => {
  const bench = new Bench(factory)
  process.once('exit', () => bench.dispose())
  const echo = await usbEcho({ device: bench, ...options })
  let here: Arrival | null = null
  let opened: number | null = null
  let queue: Promise<unknown> = Promise.resolve()

  const tell = (work: () => Promise<unknown>): Promise<unknown> => (queue = queue.then(work).catch(() => {}))
  const arrive = (arrival: Arrival): Promise<unknown> => tell(() => page.evaluate((found) => (window as unknown as Wired).__bus?.arrive(found), arrival))

  echo.listen({
    arrive: (arrival) => {
      here = arrival
      void arrive(arrival)
    },
    leave: (id) => {
      here = null
      opened = null
      void tell(() => page.evaluate((gone) => (window as unknown as Wired).__bus?.leave(gone), id))
    },
    data: (id, bytes) => {
      const text = Buffer.from(bytes).toString('base64')
      void tell(() => page.evaluate(([from, part]) => (window as unknown as Wired).__bus?.data(from, part), [id, text] as const))
    },
  })

  await page.exposeFunction('__busListen', async () => {
    if (opened !== null) await echo.close(opened)
    opened = null
    if (here) await arrive(here)
  })
  await page.exposeFunction('__busOpen', async (id: number) => {
    await echo.open(id)
    opened = id
  })
  await page.exposeFunction('__busWrite', (id: number, text: string) => echo.write(id, new Uint8Array(Buffer.from(text, 'base64'))))
  await page.exposeFunction('__busClose', async (id: number) => {
    await echo.close(id)
    opened = null
  })
  await page.addInitScript(
    `window.__serial = (${busSerial.toString()})((${pageBus.toString()})(), ${JSON.stringify({ allowed })}); Object.defineProperty(navigator, 'serial', { configurable: true, value: window.__serial })`,
  )

  return {
    echo,
    asking: () => page.evaluate(() => (window as unknown as Wired).__serial.hand.asking()),
    offered: () => page.evaluate(() => (window as unknown as Wired).__serial.hand.offered()),
    pick: (at) => page.evaluate((index) => (window as unknown as Wired).__serial.hand.pick(index), at),
    cancel: () => page.evaluate(() => (window as unknown as Wired).__serial.hand.cancel()),
  }
}

import { expect, type Locator, type Page } from '@playwright/test'
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { Port } from '../src/core/od1'
import { Bench } from './bench'

export const shots = process.env.OPENDOT_SHOTS ?? join(tmpdir(), 'opendot-shots')

export interface Rig {
  bench: Bench
  requests: string[]
  violations: string[]
  consoleErrors: string[]
  scratch: string
  wifi: { sent: string[]; fail: boolean }
  firstReport: string | null
}

const b64 = (data: Uint8Array): string => Buffer.from(data).toString('base64')

const mocks = (): void => {
  const w = window as unknown as Record<string, unknown>
  const un = (text: string): Uint8Array => Uint8Array.from(atob(text), (c) => c.charCodeAt(0))
  const en = (data: Uint8Array): string => {
    let out = ''
    for (const byte of data) out += String.fromCharCode(byte)
    return btoa(out)
  }
  const opts = (w.__opts ?? {}) as { noUsb?: boolean; noSerial?: boolean; noPicker?: boolean; noBluetooth?: boolean }
  const remove = (target: object, name: string): void => {
    Object.defineProperty(target, name, { value: undefined, configurable: true })
  }
  if (opts.noUsb) remove(navigator, 'usb')
  if (opts.noSerial) remove(navigator, 'serial')
  if (opts.noBluetooth) remove(navigator, 'bluetooth')
  if (opts.noPicker) remove(w, 'showDirectoryPicker')

  let controller: ReadableStreamDefaultController<Uint8Array> | null = null
  w.__serPush = (text: string): void => controller?.enqueue(un(text))
  w.__serLost = (): void => {
    try {
      controller?.error(new DOMException('The device has been lost.', 'NetworkError'))
    } catch {
      return
    }
  }
  const target = new EventTarget()
  const makePort = (): unknown => {
    const port = new EventTarget() as EventTarget & Record<string, unknown>
    port.readable = null
    port.writable = null
    port.open = async (): Promise<void> => {
      await (w.__serOpen as () => Promise<void>)()
      port.readable = new ReadableStream<Uint8Array>({
        start: (c) => {
          controller = c
        },
      })
      port.writable = new WritableStream<Uint8Array>({
        write: async (chunk) => {
          await (w.__serWrite as (text: string) => Promise<void>)(en(chunk))
        },
      })
    }
    port.close = async (): Promise<void> => {
      await (w.__serClose as () => Promise<void>)()
      port.readable = null
      port.writable = null
    }
    return port
  }
  if (!opts.noSerial) {
    Object.defineProperty(navigator, 'serial', {
      configurable: true,
      value: Object.assign(target, {
        requestPort: async () => makePort(),
        getPorts: async () => [],
      }),
    })
  }

  const usbTarget = new EventTarget()
  if (!opts.noUsb) {
    Object.defineProperty(navigator, 'usb', {
      configurable: true,
      value: Object.assign(usbTarget, {
        requestDevice: async () => ({
          configuration: {
            interfaces: [
              {
                interfaceNumber: 0,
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
                  },
                ],
              },
            ],
          },
          open: async () => {},
          close: async () => {},
          selectConfiguration: async () => {},
          claimInterface: async () => {},
          releaseInterface: async () => {},
          selectAlternateInterface: async () => {},
          transferOut: async (_endpoint: number, data: ArrayBuffer | ArrayBufferView) => {
            const view = ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : new Uint8Array(data)
            await (w.__usbSend as (text: string) => Promise<void>)(en(view))
            return { status: 'ok', bytesWritten: view.length }
          },
          transferIn: async () => {
            const text = await (w.__usbReceive as () => Promise<string>)()
            const bytes = un(text)
            return { status: 'ok', data: new DataView(bytes.buffer) }
          },
        }),
        getDevices: async () => [],
      }),
    })
  }

  if (!opts.noBluetooth) {
    Object.defineProperty(navigator, 'bluetooth', {
      configurable: true,
      value: {
        requestDevice: async () => {
          const device = new EventTarget() as EventTarget & Record<string, unknown>
          const make = (initial: number[]) => {
            const c = new EventTarget() as EventTarget & Record<string, unknown>
            c.value = new DataView(Uint8Array.from(initial).buffer)
            c.setTo = (bytes: number[]) => {
              c.value = new DataView(Uint8Array.from(bytes).buffer)
              c.dispatchEvent(new Event('characteristicvaluechanged'))
            }
            c.readValue = async () => c.value
            c.startNotifications = async () => c
            return c
          }
          const parts: Record<string, ReturnType<typeof make>> = {
            '00467768-6228-2272-4663-277478268001': make([1]),
            '00467768-6228-2272-4663-277478268002': make([0]),
            '00467768-6228-2272-4663-277478268004': make([]),
          }
          const command = make([])
          command.writeValueWithResponse = async (data: ArrayBuffer | ArrayBufferView) => {
            const view = ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : new Uint8Array(data)
            const text = new TextDecoder().decode(view)
            await (w.__wifiSent as (text: string) => Promise<void>)(text)
            const fail = await (w.__wifiFail as () => Promise<boolean>)()
            const state = parts['00467768-6228-2272-4663-277478268001'] as ReturnType<typeof make> & { setTo: (b: number[]) => void }
            const error = parts['00467768-6228-2272-4663-277478268002'] as ReturnType<typeof make> & { setTo: (b: number[]) => void }
            const result = parts['00467768-6228-2272-4663-277478268004'] as ReturnType<typeof make> & { setTo: (b: number[]) => void }
            setTimeout(() => state.setTo([3]), 20)
            setTimeout(() => {
              if (fail) error.setTo([3])
              else {
                state.setTo([4])
                result.setTo([1, 0, 1])
              }
            }, 80)
          }
          parts['00467768-6228-2272-4663-277478268003'] = command
          const state = parts['00467768-6228-2272-4663-277478268001'] as ReturnType<typeof make> & { setTo: (b: number[]) => void }
          setTimeout(() => state.setTo([2]), 1500)
          device.gatt = {
            connected: true,
            connect: async () => device.gatt,
            disconnect: () => {},
            getPrimaryService: async () => ({
              getCharacteristic: async (uuid: string) => parts[uuid],
            }),
          }
          return device
        },
      },
    })
  }

  if (!opts.noPicker) {
    const base = `session-${Math.random().toString(36).slice(2, 10)}`
    let count = 0
    w.showDirectoryPicker = async (): Promise<FileSystemDirectoryHandle> => {
      const root = await navigator.storage.getDirectory()
      count += 1
      return root.getDirectoryHandle(`${base}-${count}`, { create: true })
    }
  }
}

export const prepare = async (page: Page, rig: Rig, options: Record<string, boolean> = {}): Promise<void> => {
  const { bench } = rig
  let port: Port | null = null
  let queue: Promise<unknown> = Promise.resolve()
  await page.exposeFunction('__serOpen', async () => {
    port = await bench.openSerial()
    port.onData((data) => {
      queue = queue.then(() => page.evaluate((text) => (window as unknown as { __serPush: (t: string) => void }).__serPush(text), b64(data))).catch(() => {})
    })
    port.onLost(() => {
      queue = queue.then(() => page.evaluate(() => (window as unknown as { __serLost: () => void }).__serLost())).catch(() => {})
    })
  })
  await page.exposeFunction('__serWrite', async (text: string) => {
    if (!port) throw new Error('closed')
    await port.send(new Uint8Array(Buffer.from(text, 'base64')))
  })
  await page.exposeFunction('__serClose', async () => {
    await port?.close()
    port = null
  })
  await page.exposeFunction('__usbSend', async (text: string) => {
    await bench.usb.send(new Uint8Array(Buffer.from(text, 'base64')))
  })
  await page.exposeFunction('__usbReceive', async () => b64(await bench.usb.receive()))
  await page.exposeFunction('__wifiSent', (text: string) => {
    rig.wifi.sent.push(text)
  })
  await page.exposeFunction('__wifiFail', () => rig.wifi.fail)
  await page.addInitScript((value) => {
    ;(window as unknown as Record<string, unknown>).__opts = value
  }, options)
  await page.addInitScript(mocks)
}

export const watch = (page: Page, rig: Rig): void => {
  page.on('request', (request) => {
    const url = request.url()
    if (!url.startsWith(`http://127.0.0.1:${process.env.OPENDOT_TEST_PORT ?? 4173}/`) && !url.startsWith('blob:') && !url.startsWith('data:')) rig.requests.push(url)
  })
  page.on('console', (message) => {
    if (message.type() === 'error') rig.consoleErrors.push(message.text())
  })
  page.on('pageerror', (error) => rig.consoleErrors.push(`pageerror: ${error.message}`))
  page.on('crash', () => rig.consoleErrors.push('crash'))
  void page.addInitScript(() => {
    document.addEventListener('securitypolicyviolation', (event) => {
      const list = ((window as unknown as { __csp?: string[] }).__csp ??= [])
      const tag = event.target instanceof Element ? ` ${event.target.tagName}` : ''
      list.push(`${event.violatedDirective} ${event.blockedURI}${tag}`)
    })
  })
}

export const cspViolations = (page: Page): Promise<string[]> => page.evaluate(() => (window as unknown as { __csp?: string[] }).__csp ?? [])

export const newRig = (): Rig => {
  const bench = new Bench()
  process.once('exit', () => bench.dispose())
  const scratch = mkdtempSync(join(bench.root, 'e2e-'))
  return { bench, requests: [], violations: [], consoleErrors: [], scratch, wifi: { sent: [], fail: false }, firstReport: null }
}

export const keyFiles = (rig: Rig): string[] => {
  const dir = join(rig.scratch, 'keys')
  mkdirSync(dir, { recursive: true })
  return Object.entries(rig.bench.publicKeys()).map(([name, data]) => {
    const file = join(dir, name)
    writeFileSync(file, data)
    return file
  })
}

export const approvedFile = (rig: Rig): string => {
  const file = join(rig.scratch, 'approved')
  writeFileSync(file, rig.bench.approved())
  return file
}

export const heading = (page: Page): Locator => page.locator('#stage-title')

export const stage = async (page: Page, name: string | RegExp): Promise<void> => {
  await expect(heading(page)).toHaveText(name, { timeout: 60000 })
}

export const snap = async (page: Page, name: string): Promise<void> => {
  mkdirSync(shots, { recursive: true })
  await page.screenshot({ path: join(shots, `${name}.png`), fullPage: true })
}

export const nonceOf = async (page: Page): Promise<string> => {
  const text = (await page.locator('.command pre').allInnerTexts()).join('\n')
  const found = /\bn=([0-9a-f]{8,});/.exec(text)
  if (!found) throw new Error('no nonce on the page')
  return found[1] as string
}

export const shoot = async (page: Page, name: string, overflow: string[] = []): Promise<void> => {
  const size = page.viewportSize() ?? { width: 1100, height: 900 }
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' })
  await snap(page, `${name}-light`)
  await page.emulateMedia({ colorScheme: 'dark' })
  await snap(page, `${name}-dark`)
  await page.emulateMedia({ colorScheme: 'light' })
  await page.setViewportSize({ width: 360, height: 800 })
  await snap(page, `${name}-360`)
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)
  if (wide > 0) overflow.push(`${name}: ${wide}px wider than 360`)
  await page.setViewportSize(size)
}

export const expert = async (page: Page): Promise<void> => {
  const stages = page.locator('.stages')
  const open = page.getByRole('button', { name: 'Expert mode', exact: true })
  await expect(open.or(stages).first()).toBeVisible()
  if (await stages.isVisible()) return
  await open.click()
  const confirm = page.getByRole('button', { name: 'Open expert mode', exact: true })
  await expect(confirm.or(stages).first()).toBeVisible()
  if (await confirm.isVisible()) await confirm.click()
  await expect(stages).toBeVisible()
}

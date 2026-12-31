import { randomBytes } from 'node:crypto'
import { chmodSync, existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { equal, unbase64, utf8, type Bytes } from '../src/core/bytes'
import type { Port } from '../src/core/od1'
import { bl2Loader } from './bl2-loader'
import { Device } from './device'
import { getty } from './getty'
import { factory } from './setup'
import { loaderModel, loaderPort } from './soft-loader'
import type { Arrival, BusListener, UsbEcho } from './usb-bus'
import { testRelease, type TestRelease } from './usb-release'

export interface Times {
  window: number
  gap: number
  boot: number
  trial: number
}

export interface EchoOptions extends Partial<Times> {
  release?: TestRelease
  device?: Device
}

export interface SimulatedEcho extends UsbEcho {
  readonly device: Device
}

interface Stage {
  write(bytes: Uint8Array): Promise<void>
  end(): void
}

interface Present {
  arrival: Arrival
  stage: Stage
  open: boolean
  held: Uint8Array[]
}

const HELD_LIMIT = 65536
const LAST_WORDS = 20
const REPORT = readFileSync(fileURLToPath(new URL('../shared/report.sh', import.meta.url)), 'utf8').trim().split('NONCE') as [string, string]
const TRY_A = '/usr/sbin/opendot-ota-restart try-a'
const MARKED = /^(.*); echo OD1R''([0-9a-f]+)$/
const SAME_START = /^\[ "\$\(cat \/proc\/sys\/kernel\/random\/boot_id\)" = "([0-9a-f-]*)" \] && (.+)$/
const HELPER = /^sh \S+\/od1\.sh [0-9a-f]+ [0-9a-f]{8} (.+)$/

const reportNonce = (line: string): string | null => {
  const [before, after] = REPORT
  if (!line.startsWith(before) || !line.endsWith(after)) return null
  const nonce = line.slice(before.length, line.length - after.length)
  return /^[0-9a-f]{16}$/.test(nonce) ? nonce : null
}

const pause = (ms: number): void => void Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms)

export const usbEcho = async (options: EchoOptions = {}): Promise<SimulatedEcho> => {
  const { window = 760, gap = 50, boot = 1000, trial = 20000 } = options
  const release = options.release ?? testRelease()
  const device = options.device ?? new Device(factory)
  const dmesg = join(device.base, 'root/bin/dmesg')
  writeFileSync(dmesg, "#!/bin/sh\necho 'no deadman, the watchdog is fed until a reset'\n")
  chmodSync(dmesg, 0o755)
  const { usb, device: ids, limits } = release.plan
  const ram = unbase64(release.ramUboot)
  const flasher = release.files.get('file-flasher') as Bytes
  const listeners: BusListener[] = []
  const events: string[] = []
  let powered = false
  let present: Present | null = null
  let count = 0
  let timers: NodeJS.Timeout[] = []

  const note = (event: string): void => void events.push(event)
  const later = (ms: number, run: () => void): void => void timers.push(setTimeout(run, ms))

  const say = (from: Present, bytes: Uint8Array): void => {
    if (from !== present) return
    if (from.open && from.held.length === 0) for (const listener of listeners) listener.data(from.arrival.id, bytes)
    else if (from.held.reduce((sum, part) => sum + part.length, bytes.length) <= HELD_LIMIT) from.held.push(bytes)
  }

  const arrive = (id: { vendorId: number; productId: number }, serialNumber: string | null, make: (say: (bytes: Uint8Array) => void) => Stage): void => {
    const made: Present = { arrival: { id: ++count, ...id, serialNumber }, stage: { write: async () => {}, end: () => {} }, open: false, held: [] }
    present = made
    made.stage = make((bytes) => say(made, bytes))
    for (const listener of listeners) listener.arrive(made.arrival)
  }

  const leave = (): void => {
    for (const timer of timers) clearTimeout(timer)
    timers = []
    const gone = present
    present = null
    if (!gone) return
    gone.stage.end()
    for (const listener of listeners) listener.leave(gone.arrival.id)
  }

  const restart = (): void => {
    leave()
    const settled = (): void => {
      if (existsSync(join(device.base, 'down'))) later(20, settled)
      else bl2()
    }
    later(gap, settled)
  }

  const bl2 = (): void => {
    note('bl2')
    let greeted = false
    let image: Bytes = new Uint8Array(0)
    let started = false
    const start = (): void => {
      if (started) return
      started = true
      const ours = equal(image, ram)
      note(ours ? 'bl2 started the loader' : 'bl2 refused the image')
      later(LAST_WORDS, () => {
        leave()
        if (ours) later(gap, loader)
        else fromFlash()
      })
    }
    arrive({ vendorId: 0x0e8d, productId: 0x2000 }, null, (send) => {
      const take = bl2Loader((bytes) => send(Uint8Array.from(bytes)), {
        greeted: () => (greeted = true),
        image: (bytes) => (image = Uint8Array.from(bytes)),
        started: start,
      })
      return { write: async (bytes) => take(bytes), end: () => {} }
    })
    later(window, () => {
      if (greeted) return
      note('bl2 missed')
      leave()
      fromFlash()
    })
  }

  const loader = (): void => {
    note('loader')
    const port = loaderPort(loaderModel({
      boot: randomBytes(16).toString('hex'),
      before: (command) => command !== 'DATA' && note(`loader ${command}`),
      dryRun: () => device.sim('dry-run').trim(),
      onStart: (image) => {
        const ours = equal(image, flasher)
        note(ours ? 'loader started the installer' : 'loader started another image')
        later(LAST_WORDS, () => {
          leave()
          if (ours) later(boot, installer)
        })
      },
    }))
    arrive(usb.loader, usb.serial, (send) => {
      port.onData(send)
      return { write: (bytes) => port.send(bytes), end: port.unplug }
    })
  }

  const installer = (): void => {
    note('installer')
    const started = device.starts()
    let port: Port | null = null
    let over = false
    let line = ''
    const listen = (bytes: Uint8Array): void => {
      for (const byte of bytes) {
        if (byte !== 10) {
          line += String.fromCharCode(byte)
          continue
        }
        const command = HELPER.exec(line)?.[1]
        if (command && command !== 'poll') note(`installer ${command}`)
        line = ''
      }
    }
    arrive(usb.installer, usb.serial, (send) => {
      const connect = async (): Promise<void> => {
        const opened = await device.openSerial()
        if (over) return opened.close()
        port = opened
        opened.onData((bytes) => send(Uint8Array.from(bytes)))
        opened.onLost(() => {
          if (device.starts() === started) void connect()
          else restart()
        })
      }
      void connect()
      return {
        write: async (bytes) => {
          listen(bytes)
          await port?.send(bytes).catch(() => {})
        },
        end: () => {
          over = true
          void port?.close()
        },
      }
    })
  }

  const fromFlash = (): void => {
    const found = device.sim('start').trim()
    note(found)
    if (found.startsWith('opendot ')) later(boot, () => opendot(found.endsWith(' trial')))
  }

  const opendot = (tried: boolean): void => {
    note('opendot console')
    let over = false
    const run = (line: string): string | null => {
      if (over) return null
      const [, marked, mark] = MARKED.exec(line) ?? []
      if (marked !== undefined) {
        const answer = run(marked)
        return answer === null ? null : `${answer}OD1R${mark}\n`
      }
      const [, start, guarded] = SAME_START.exec(line) ?? []
      if (guarded !== undefined) return start === readFileSync(join(device.base, 'root/proc/sys/kernel/random/boot_id'), 'utf8').trim() ? run(guarded) : ''
      const nonce = reportNonce(line)
      if (nonce) {
        note('opendot report')
        return device.sim('boot', nonce)
      }
      if (line === TRY_A) {
        note('opendot try-a')
        const before = device.starts()
        device.sim('try-a')
        if (device.starts() === before) return ''
        over = true
        later(LAST_WORDS, restart)
        return null
      }
      return line === '' ? '' : `-sh: ${line.split(' ')[0]}: not found\n`
    }
    arrive({ vendorId: ids.serial.vendor, productId: ids.serial.product }, null, (send) => {
      const take = getty({ say: (text) => send(utf8(text)), run }, limits.shellLineBytes)
      return { write: async (bytes) => take(bytes), end: () => (over = true) }
    })
    if (!tried) return
    later(trial, () => {
      device.power()
      restart()
    })
  }

  const unplug = (): void => {
    if (!powered) return
    powered = false
    note('unplugged')
    leave()
    for (let waited = 0; existsSync(join(device.base, 'down')); waited += 20) {
      if (waited > 30000) throw new Error('the restart of the simulated Echo does not end')
      pause(20)
    }
    device.power()
  }

  const connected = (id: number): Present => {
    if (present?.arrival.id !== id) throw new Error('the device is gone')
    return present
  }

  return {
    device,
    listen: (listener) => {
      listeners.push(listener)
      if (present) listener.arrive(present.arrival)
    },
    open: async (id) => {
      const found = connected(id)
      if (found.open) throw new Error('the port is already open')
      found.open = true
      setTimeout(() => {
        if (found === present && found.open) for (const bytes of found.held.splice(0)) say(found, bytes)
      }, 0)
    },
    write: async (id, bytes) => {
      const found = connected(id)
      if (!found.open) throw new Error('the port is not open')
      await found.stage.write(bytes)
    },
    close: async (id) => {
      if (present?.arrival.id === id) present.open = false
    },
    plug: () => {
      if (powered) return
      powered = true
      note('plugged')
      later(gap, bl2)
    },
    unplug,
    volume: (name) => new Uint8Array(device.torn(name) ? device.half(name) : device.volume(name)),
    seen: () => events.slice(),
    dispose: async () => {
      unplug()
      device.dispose()
    },
  }
}

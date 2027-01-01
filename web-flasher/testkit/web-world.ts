import { hex, random, utf8 } from '../src/core/bytes'
import type { Port, Tuning } from '../src/core/od1'
import type { Plan } from '../src/core/plan'
import type { Cable, Stage } from '../src/core/web/parts'
import { Stop } from '../src/core/stop'
import { webSerial } from '../src/host/web-serial'
import { bl2Loader } from './bl2-loader'
import type { FakeClock } from './fake-clock'
import type { ReleaseKit } from './release-kit'
import { loaderModel, loaderPort, type LoaderModel, type LoaderPort } from './soft-loader'
import { mockSerial, type SerialModel } from './web-serial'

const WINDOW_OVER = 5700
const COMES = 1000
const APPEARS = 5000

export interface Unit {
  readonly rules: Plan
  readonly tuning: Partial<Tuning>
  readonly commands: string[]
  kit(): ReleaseKit
  starts(): number
  boot(): string
  installed(): boolean
  restart(): void
  open(): Promise<Port>
  report(nonce: string): string | null
  tryA(): void
}

interface Answers {
  loader: (model: LoaderModel, count: number) => void
  report: (line: string, count: number) => string | null
  installer: (port: Port) => Port | null
  console: 'login' | 'shell' | 'silent'
}

interface Waiting {
  stage: Stage
  resolve: (port: Port) => void
}

export class World {
  readonly answers: Answers = { loader: () => {}, report: (line) => line, installer: (port) => port, console: 'login' }
  readonly serial: ReturnType<typeof mockSerial>
  readonly cable: Cable<SerialPort>
  readonly log: string[] = []
  readonly consoleLines: string[] = []
  powered = true
  reports = 0
  private images = 0
  private loaders = 0
  private loader: LoaderPort | null = null
  private installer: { lose: () => void } | null = null
  private opendot: (() => void) | null = null
  private present: { stage: Stage; port: Port } | null = null
  private waiting: Waiting | null = null
  private watching: ((stage: Stage) => void) | null = null
  private readonly granted = new Set<Stage>()
  private readonly unit: Unit
  private readonly clock: FakeClock

  constructor(unit: Unit, clock: FakeClock, browser: SerialModel['browser'] = 'firefox', serialNumber = true) {
    this.unit = unit
    this.clock = clock
    this.serial = mockSerial({ browser, serialNumber, after: (ms, run) => void clock.after(ms, run), now: clock.now }, bl2Loader)
    this.cable = {
      factory: webSerial(this.serial.serial),
      allowed: (stage) => this.allowed(stage),
      ask: async (stage) => {
        this.log.push(`ask ${stage}`)
        this.granted.add(stage)
        return this.present?.stage === stage
      },
      next: (stage, limit) => this.next(stage, limit),
    }
  }

  get talking(): boolean {
    return this.installer !== null
  }

  private allowed(stage: Stage): Promise<boolean> {
    if (this.shows(stage)) return Promise.resolve(this.granted.has(stage))
    return new Promise((resolve) => {
      const cancel = this.clock.after(APPEARS, () => {
        this.watching = null
        resolve(false)
      })
      this.watching = (come) => {
        if (come !== stage) return
        cancel()
        this.watching = null
        resolve(this.granted.has(stage))
      }
    })
  }

  shows(stage: Stage): boolean {
    return this.present?.stage === stage
  }

  private next(stage: Stage, limit: number): Promise<Port> {
    if (!this.granted.has(stage)) throw new Error(`no permission for ${stage}`)
    if (this.present?.stage === stage) return Promise.resolve(this.taken())
    return new Promise((resolve, reject) => {
      const cancel = this.clock.after(limit, () => {
        this.waiting = null
        reject(new Stop('E_TIMEOUT', 'nothing came'))
      })
      this.waiting = {
        stage,
        resolve: (port) => {
          cancel()
          resolve(port)
        },
      }
    })
  }

  private taken(): Port {
    const { port } = this.present as { port: Port }
    this.present = null
    return port
  }

  private arrive(stage: Stage, port: Port): void {
    this.log.push(stage)
    this.present = { stage, port }
    this.watching?.(stage)
    if (this.waiting?.stage !== stage) return
    const { resolve } = this.waiting
    this.waiting = null
    resolve(this.taken())
  }

  private leave(): void {
    this.present = null
    this.loader?.unplug()
    this.loader = null
    this.installer?.lose()
    this.opendot?.()
    this.opendot = null
  }

  cut(): void {
    this.log.push('cut')
    this.powered = false
    this.unit.restart()
    this.leave()
    this.serial.unplug()
  }

  give(): void {
    this.log.push('power')
    this.powered = true
    this.window()
  }

  private window(): void {
    const { images } = this
    const start = this.unit.starts()
    this.serial.power()
    this.clock.after(WINDOW_OVER, () => {
      if (this.images === images && this.powered && this.unit.starts() === start) this.fromFlash()
    })
  }

  look(): boolean {
    const sent = this.serial.images().length
    if (sent === this.images) return false
    this.images = sent
    this.clock.after(COMES, () => this.startLoader())
    return true
  }

  private startLoader(): void {
    if (!this.powered) return
    this.serial.unplug()
    this.loaders += 1
    const model = loaderModel({
      boot: hex(random(16)),
      onStart: () => void this.clock.after(COMES, () => void this.startInstaller()),
    })
    this.answers.loader(model, this.loaders)
    this.loader = loaderPort(model)
    this.arrive('loader', this.loader)
  }

  private async startInstaller(): Promise<void> {
    const start = this.unit.starts()
    const port = this.answers.installer(await this.unit.open())
    if (!port) return
    const listeners: (() => void)[] = []
    let gone = false
    const lose = (): void => {
      if (gone) return
      gone = true
      this.installer = null
      for (const listener of listeners) listener()
      if (this.powered && this.unit.starts() !== start) this.window()
    }
    port.onLost(lose)
    this.installer = { lose }
    this.arrive('installer', {
      send: (data, ready) => (gone ? Promise.reject(new Error('closed')) : port.send(data, ready)),
      onData: (listener) => port.onData((data) => gone || listener(data)),
      onLost: (listener) => {
        listeners.push(listener)
        if (gone) listener()
      },
      close: async () => {
        if (this.installer?.lose === lose) this.installer = null
        await port.close()
      },
    })
  }

  private fromFlash(): void {
    this.log.push('flash')
    if (!this.unit.installed()) return
    this.arrive('opendot', this.console())
  }

  private console(): Port {
    let logged = this.answers.console === 'shell'
    let pending = ''
    let listener: (data: Uint8Array) => void = () => {}
    const lost: (() => void)[] = []
    let gone = false
    const lose = (): void => {
      gone = true
      for (const one of lost) one()
    }
    this.opendot = lose
    const say = (text: string): void => {
      if (!gone && this.answers.console !== 'silent') listener(utf8(text))
    }
    const run = (line: string): void => {
      if (line.includes('try-a')) {
        say(`${line}\r\n`)
        if (!line.includes(`"${this.unit.boot()}"`)) return say('# ')
        this.unit.tryA()
        lose()
        this.clock.after(10000, () => this.fromFlash())
        return
      }
      const own = /^n=([0-9a-f]{16});/.exec(line)?.[1]
      const mark = /echo OD1R''([0-9a-f]+)$/.exec(line)?.[1]
      const found = own === undefined ? null : this.unit.report(own)
      const told = found === null ? null : this.answers.report(found, ++this.reports)
      say(`${line}\r\n${told === null ? '' : `${told}\r\n`}OD1R${mark}\r\n# `)
    }
    const take = (line: string): void => {
      this.consoleLines.push(line)
      if (!logged) {
        logged = line === 'root'
        say(logged ? 'root\r\n\r\n# ' : '\r\nopendot login: ')
      } else if (line === '') say('\r\n# ')
      else run(line)
    }
    return {
      send: async (data) => {
        if (gone) throw new Error('closed')
        const lines = (pending + new TextDecoder().decode(data)).split('\n')
        pending = lines.pop() as string
        for (const line of lines) queueMicrotask(() => take(line))
      },
      onData: (next) => {
        listener = next
      },
      onLost: (next) => void lost.push(next),
      close: async () => {},
    }
  }
}

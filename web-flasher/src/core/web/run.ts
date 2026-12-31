import type { AccessFiles } from '../access'
import type { Accepted, Copied, Permit, Recognised, Taken } from '../gate'
import type { Od1 } from '../od1'
import type { Ol1 } from '../ol1'
import { sha, type Bytes } from '../bytes'
import { LinkLost, Stop } from '../stop'
import { digestSource, type Digest, type Source } from '../store'
import type { Console } from './console'
import type { Outside, ReleaseFiles, Session, Stage } from './parts'
import { View } from './view'
import { Wire } from './wire'

const PERMISSION_LIMIT = 600000

interface Held {
  files?: ReleaseFiles
  session?: Session
  access?: AccessFiles
  taken?: Taken
  copied?: Copied
  recognised?: Recognised
  accepted?: Accepted
  permit?: Permit
  od?: Od1
  loader?: Ol1
}

const changed = (role: string): Stop => new Stop('E_HASH', `The file ${role} of the release is not the one of its signed list.`)

export const state = (message: string): Stop => new Stop('E_STATE', message)

const closing = (): Stop => state('The page is closing.')

export class Run {
  readonly outside: Outside<unknown>
  readonly view = new View()
  readonly loaders = new Set<string>()
  readonly starts: string[] = []
  readonly held: Held = {}
  written = false
  press: (() => void) | null = null
  console: Console | null = null
  private wire: Wire | null = null
  private granted: (() => void) | null = null
  private closed = false
  private readonly waits = new Set<(stop: Stop) => void>()

  constructor(outside: Outside<unknown>) {
    this.outside = outside
  }

  get<K extends keyof Held>(name: K): NonNullable<Held[K]> {
    const value = this.held[name]
    if (value !== undefined) return value as NonNullable<Held[K]>
    throw name === 'od' || name === 'loader' ? new LinkLost() : state('An earlier step of the installation is missing.')
  }

  alive(): void {
    if (this.closed) throw closing()
  }

  until<T>(work: Promise<T>, limit?: number, late: () => Stop = closing): Promise<T> {
    return new Promise((resolve, reject) => {
      const end = (): void => {
        this.waits.delete(stop)
        cancel()
      }
      const stop = (reason: Stop): void => {
        end()
        reject(reason)
      }
      const cancel = limit === undefined ? () => {} : this.outside.clock.after(limit, () => stop(late()))
      work.then(
        (value) => {
          end()
          resolve(value)
        },
        (error: unknown) => {
          end()
          reject(error)
        },
      )
      this.waits.add(stop)
      if (this.closed) stop(closing())
    })
  }

  sleep(ms: number): Promise<void> {
    return this.until(new Promise((resolve) => void this.outside.clock.after(ms, resolve)))
  }

  powerGone(): Promise<void> {
    const wire = this.wire
    return new Promise((resolve) => {
      let pressed = false
      const look = (): void => {
        if (pressed && (wire?.gone ?? true)) resolve()
      }
      this.press = () => {
        pressed = true
        look()
      }
      wire?.onLost(look)
    })
  }

  linked(): boolean {
    return this.wire !== null && !this.wire.gone
  }

  unlink(): void {
    const { wire } = this
    this.wire = null
    delete this.held.od
    delete this.held.loader
    this.view.whole({ link: 'none' })
    if (!wire) return
    this.held.session?.disconnected()
    void wire.close().catch(() => {})
  }

  async allow(): Promise<void> {
    const stage = this.view.simple.web?.allow
    if (!stage) throw state('No permission is asked for now.')
    if (await this.outside.cable.ask(stage)) this.granted?.()
  }

  private async permission(stage: Stage, limit: number, late: () => Stop): Promise<void> {
    const given = new Promise<void>((resolve) => {
      this.granted = resolve
    })
    this.view.web({ allow: stage })
    try {
      await this.until(given, limit, late)
    } finally {
      this.granted = null
      this.view.web({ allow: null })
    }
  }

  async reach(stage: Stage, limit: number, late: () => Stop, patience = PERMISSION_LIMIT): Promise<Wire> {
    this.unlink()
    const { cable } = this.outside
    if (!(await this.until(cable.allowed(stage)))) await this.permission(stage, patience, late)
    const port = await cable.next(stage, limit).catch((error: unknown) => {
      throw error instanceof Stop && error.code === 'E_DEVICE' ? error : late()
    })
    const wire = new Wire(port)
    if (this.closed) {
      await wire.close()
      throw closing()
    }
    this.wire = wire
    wire.onLost(() => {
      if (this.wire !== wire) return
      this.held.session?.disconnected()
      this.view.whole({ link: 'none' })
    })
    this.view.whole({ link: 'serial' })
    return wire
  }

  listed(role: string): string {
    const item = this.get('files').release.files.find((file) => file.role === role)
    if (!item) throw changed(role)
    return item.sha256
  }

  async role(role: string): Promise<Bytes> {
    const data = await this.get('files').load(role)
    if (sha(data) !== this.listed(role)) throw changed(role)
    return data
  }

  async image(role: string, volume: string): Promise<{ source: Source; digest: Digest }> {
    const source = await this.get('files').open(role)
    const digest = await this.digest(source, volume)
    if (digest.sha256 !== this.listed(role)) throw changed(role)
    return { source, digest }
  }

  digest(source: Source, volume: string): Promise<Digest> {
    const { volumes, limits } = this.outside.rules
    const lebs = volumes.find(({ name }) => name === volume)?.lebs
    if (lebs === undefined) throw state(`There is no volume ${volume}.`)
    return digestSource(source, lebs * limits.leb)
  }

  async upload(name: string, source: Source, progress?: (done: number) => void): Promise<string> {
    const od = this.get('od')
    await od.remove(name)
    await od.put(name, source, progress)
    return od.path(name)
  }

  async close(): Promise<void> {
    this.closed = true
    for (const stop of [...this.waits]) stop(closing())
    this.unlink()
    await this.held.session?.close()
  }
}

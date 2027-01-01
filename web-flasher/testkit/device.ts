import { ed25519 } from '@noble/curves/ed25519.js'
import { execFileSync, spawn, type ChildProcessByStdio } from 'node:child_process'
import { chmodSync, cpSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { Readable, Writable } from 'node:stream'
import { concat, hex, sha, utf8 } from '../src/core/bytes'
import type { UsbPipe } from '../src/core/fastboot'
import { publicHex, sshPublic } from '../src/core/keys'
import type { Port } from '../src/core/od1'
import { device, template } from './setup'

export type Child = ChildProcessByStdio<Writable, Readable, null>

export interface Strike {
  kind: string
  nth: number
  place?: 'first' | 'last'
}

export const garbled = (byte: number): number =>
  [1, 2, 4, 8, 16, 32, 64].map((bit) => byte ^ bit).find((out) => /[0-9A-Za-z]/.test(String.fromCharCode(out))) ?? byte

const kindOf = (line: string): string => {
  if (line.startsWith(':')) return 'data'
  const words = /^sh \S+\/od1\.sh \S+ \S+ (\S+)(?: (\S+))?/.exec(line)
  if (!words) return 'other'
  return words[1] === 'flash' ? `flash ${words[2]}` : (words[1] as string)
}

export const seed = (n: number): Uint8Array<ArrayBuffer> => Uint8Array.from({ length: 32 }, (_, i) => (i * 7 + n) & 255)

export const approvedList = (sequence: number, builds: { version: string; fit: Uint8Array; system: Uint8Array }[], approver: Uint8Array): Uint8Array<ArrayBuffer> => {
  const lines = builds.map(({ version, fit, system }) => `build ${version} ${fit.length} ${sha(fit)} ${system.length} ${sha(system)}\n`)
  const body = `opendot-ota-approved 2\nsequence ${sequence}\n${lines.join('')}`
  return utf8(`${body}signature ${hex(ed25519.sign(concat(utf8('opendot approved builds 1\0'), utf8(body)), approver))}\n`)
}

export class MockFastboot implements UsbPipe {
  vars: Record<string, string> = {
    product: 'cannoli', 'opendot-build': 'phase3-ram-linux 1', 'opendot-el': '3', 'max-download-size': '0x01000000', 'opendot-ab': '-', 'opendot-oem': '-',
  }
  dry = ''
  readonly commands: string[] = []
  readonly image: Uint8Array[] = []
  booted = false
  dropAt: number | null = null
  private expect = 0
  private readonly answers: string[] = []
  private waiting: ((answer: string) => void) | null = null

  private push(...items: string[]): void {
    for (const item of items) {
      if (this.waiting) {
        const wake = this.waiting
        this.waiting = null
        wake(item)
      } else this.answers.push(item)
    }
  }

  async send(data: Uint8Array): Promise<void> {
    if (this.expect > 0) {
      this.image.push(data.slice())
      this.expect -= data.length
      const got = this.image.reduce((sum, part) => sum + part.length, 0)
      if (this.dropAt !== null && got >= this.dropAt) throw new DOMException('The device was disconnected.', 'NetworkError')
      if (this.expect === 0) this.push('OKAY')
      return
    }
    const line = Buffer.from(data).toString()
    this.commands.push(line)
    if (line.startsWith('getvar:')) this.push(`OKAY${this.vars[line.slice(7)] ?? ''}`)
    else if (line.startsWith('download:')) {
      this.expect = parseInt(line.slice(9), 16)
      this.push(`DATA${line.slice(9)}`)
    } else if (line === 'boot') {
      this.booted = true
      this.push('INFObooting', 'OKAY')
    } else if (line === 'oem board:ab-dryrun') {
      this.vars['opendot-ab'] = this.dry
      this.push('OKAY')
    } else this.push('FAILunknown command')
  }

  async receive(): Promise<Uint8Array> {
    const answer = this.answers.shift()
    if (answer !== undefined) return Buffer.from(answer)
    return Buffer.from(await new Promise<string>((resolve) => {
      this.waiting = resolve
    }))
  }

  async close(): Promise<void> {}
}

export class Device {
  readonly root: string
  readonly base: string
  usb = new MockFastboot()
  corrupt: { at: number; inbound: boolean }[] = []
  dropAfter: number | null = null
  sent = 0
  flipped = 0
  longest = 0
  private received = 0
  private column = 0
  private strikes: Strike[] = []
  private readonly kinds = new Map<string, number>()
  private held: Buffer | null = null
  private readonly children: Child[] = []

  constructor(from: Device | string = template) {
    this.root = mkdtempSync(join(tmpdir(), 'opendot-bench-'))
    this.base = join(this.root, 'device')
    if (typeof from !== 'string') cpSync(from.root, this.root, { recursive: true, verbatimSymlinks: true })
    else cpSync(from, this.base, { recursive: true, verbatimSymlinks: true })
  }

  strike(strikes: Strike[]): void {
    this.strikes = [...strikes]
    this.kinds.clear()
    this.held ??= Buffer.alloc(0)
  }

  struck(kind: string): number {
    return this.kinds.get(kind) ?? 0
  }

  waiting(): Strike[] {
    return [...this.strikes]
  }

  private lines(data: Buffer): Buffer {
    if (this.held === null) return data
    const all = Buffer.concat([this.held, data])
    const whole = all.lastIndexOf(10) + 1
    this.held = all.subarray(whole)
    for (let start = 0; start < whole; ) {
      const end = all.indexOf(10, start)
      const kind = kindOf(all.toString('latin1', start, end))
      const nth = this.struck(kind) + 1
      this.kinds.set(kind, nth)
      const index = this.strikes.findIndex((strike) => strike.kind === kind && strike.nth === nth)
      if (index >= 0) {
        const at = this.strikes[index]?.place === 'first' ? start : end - 1
        const byte = all[at] as number
        all[at] = kind === 'data' ? byte ^ 1 : garbled(byte)
        this.strikes.splice(index, 1)
        this.flipped++
      }
      start = end + 1
    }
    return all.subarray(0, whole)
  }

  protected start(): Child {
    return spawn('python3', [device, 'serial', this.base], { stdio: ['pipe', 'pipe', 'inherit'] })
  }

  sim(...args: string[]): string {
    return execFileSync('python3', [device, args[0] as string, this.base, ...args.slice(1)], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] })
  }

  power(): void {
    this.sim('power')
  }

  faults(faults: object): void {
    writeFileSync(join(this.base, 'faults.json'), JSON.stringify(faults))
  }

  starts(): number {
    return Number(readFileSync(join(this.base, 'generation'), 'utf8'))
  }

  half(name: string): Buffer {
    const path = join(this.base, 'vol', name)
    chmodSync(path, 0o600)
    const data = readFileSync(path)
    chmodSync(path, 0)
    return data
  }

  original(name: string): Buffer {
    return readFileSync(join(template, 'vol', name))
  }

  userdata(): Record<string, string> {
    const base = join(this.base, 'userdata')
    const files = readdirSync(base, { recursive: true, withFileTypes: true }).filter((entry) => entry.isFile())
    return Object.fromEntries(files.map((entry) => {
      const file = join(entry.parentPath, entry.name)
      return [file.slice(base.length + 1), readFileSync(file).toString('hex')] as const
    }).sort())
  }

  volume(name: string): Buffer {
    return readFileSync(join(this.base, 'vol', name))
  }

  torn(name: string): boolean {
    return existsSync(join(this.base, 'vol', `${name}.torn`))
  }

  async openSerial(): Promise<Port> {
    const child = this.start()
    if (this.held !== null) this.held = Buffer.alloc(0)
    this.children.push(child)
    let lost = (): void => {}
    let alive = true
    const gone = (): void => {
      if (alive) lost()
      alive = false
    }
    child.on('exit', gone)
    child.stdin.on('error', gone)
    return {
      send: async (data, ready) => {
        if (!alive) throw new Error('closed')
        ready?.()
        const copy = Buffer.from(data)
        for (const byte of copy) {
          this.column = byte === 10 ? 0 : this.column + 1
          this.longest = Math.max(this.longest, this.column)
        }
        for (const fault of this.corrupt) {
          const at = fault.at - this.sent
          if (!fault.inbound && at >= 0 && at < copy.length) {
            copy[at] = (copy[at] as number) ^ 1
            this.flipped++
          }
        }
        this.sent += copy.length
        if (this.dropAfter !== null && this.sent >= this.dropAfter) {
          this.dropAfter = null
          child.kill()
          throw new Error('unplugged')
        }
        if (child.stdin.write(this.lines(copy))) return
        await new Promise<void>((resolve, reject) => {
          const stop = (): void => reject(new Error('closed'))
          child.once('exit', stop)
          child.stdin.once('drain', () => {
            child.off('exit', stop)
            resolve()
          })
        })
      },
      onData: (listener) => {
        child.stdout.on('data', (data: Buffer) => {
          for (const fault of this.corrupt) {
            const at = fault.at - this.received
            if (fault.inbound && at >= 0 && at < data.length) {
              data[at] = (data[at] as number) ^ 1
              this.flipped++
            }
          }
          this.received += data.length
          listener(data)
        })
      },
      onLost: (listener) => {
        lost = listener
      },
      close: async () => {
        alive = false
        child.kill()
      },
    }
  }

  versions(): [string, string] {
    return readdirSync(join(this.base, 'package')).filter((name) => name !== 'SHA256SUMS').sort() as [string, string]
  }

  approved(): Uint8Array {
    const read = (version: string, file: string): Uint8Array => new Uint8Array(readFileSync(join(this.base, 'package', version, file)))
    const builds = this.versions().map((version) => ({ version, fit: read(version, 'cannoli-612.itb'), system: read(version, 'system-cannoli-base.sqfs') }))
    return approvedList(7, builds, seed(1))
  }

  publicKeys(): Record<string, string> {
    return {
      'approver.pub': `${publicHex(seed(1))}\n`, 'controller.pub': `${publicHex(seed(2))}\n`,
      'install.pub': sshPublic(seed(3)), 'control.pub': sshPublic(seed(4)),
    }
  }

  approverHex(): string {
    return hex(ed25519.getPublicKey(seed(1)))
  }

  mac(): string {
    return readFileSync(join(this.base, 'mac'), 'utf8').trim()
  }

  dispose(): void {
    for (const child of this.children) child.kill()
    rmSync(this.root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
}

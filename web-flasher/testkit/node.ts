import { ed25519 } from '@noble/curves/ed25519.js'
import { execFileSync, spawn } from 'node:child_process'
import { cpSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { mkdir, open, rename, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import type { Host, StepInput } from '../src/core/backend'
import { hex, sha } from '../src/core/bytes'
import { Engine } from '../src/core/engine'
import type { UsbPipe } from '../src/core/fastboot'
import { publicHex, sshPublic } from '../src/core/keys'
import type { Port } from '../src/core/od1'
import { approvedText } from '../src/core/package'
import { plan } from '../src/core/plan'
import { bytesSource, type Source, type Store } from '../src/core/store'
import { device, template } from './setup'

const seed = (n: number): Uint8Array<ArrayBuffer> => Uint8Array.from({ length: 32 }, (_, i) => (i * 7 + n) & 255)

export class DiskStore implements Store {
  readonly label = 'session'
  readonly root: string
  constructor(root: string) {
    this.root = root
  }

  async open(path: string): Promise<Source | null> {
    const file = join(this.root, path)
    if (!existsSync(file)) return null
    const handle = await open(file)
    const { size } = await handle.stat()
    await handle.close()
    return {
      size,
      read: async (offset, length) => {
        const reader = await open(file)
        try {
          const data = new Uint8Array(Math.min(length, size - offset))
          await reader.read(data, 0, data.length, offset)
          return data
        } finally {
          await reader.close()
        }
      },
    }
  }

  async create(path: string) {
    const file = join(this.root, path)
    await mkdir(dirname(file), { recursive: true })
    const handle = await open(`${file}.part`, 'w')
    return {
      write: async (data: Uint8Array) => {
        await handle.write(data)
      },
      close: async () => {
        await handle.close()
        await rename(`${file}.part`, file)
      },
    }
  }

  async remove(path: string): Promise<void> {
    await rm(join(this.root, path), { force: true })
  }
}

export class MockFastboot implements UsbPipe {
  readonly commands: string[] = []
  readonly image: Uint8Array[] = []
  vars: Record<string, string> = {
    product: 'cannoli', 'opendot-build': 'phase3-ram-linux 1', 'opendot-el': '3', 'max-download-size': '0x01000000', 'opendot-ab': '-', 'opendot-oem': '-',
  }
  booted = false
  dropAt: number | null = null
  dry = ''
  private expect = 0
  private readonly answers: string[] = []

  async send(data: Uint8Array): Promise<void> {
    if (this.expect > 0) {
      this.image.push(data.slice())
      this.expect -= data.length
      const got = this.image.reduce((sum, part) => sum + part.length, 0)
      if (this.dropAt !== null && got >= this.dropAt) throw new DOMException('The device was disconnected.', 'NetworkError')
      if (this.expect === 0) this.answers.push('OKAY')
      return
    }
    const line = Buffer.from(data).toString()
    this.commands.push(line)
    if (line.startsWith('getvar:')) this.answers.push(`OKAY${this.vars[line.slice(7)] ?? ''}`)
    else if (line.startsWith('download:')) {
      this.expect = parseInt(line.slice(9), 16)
      this.answers.push(`DATA${line.slice(9)}`)
    } else if (line === 'boot') {
      this.booted = true
      this.answers.push('INFObooting', 'OKAY')
    } else if (line === 'oem board:ab-dryrun') {
      this.vars['opendot-ab'] = this.dry
      this.answers.push('OKAY')
    } else this.answers.push('FAILunknown command')
  }

  async receive(): Promise<Uint8Array> {
    const answer = this.answers.shift()
    if (answer === undefined) return new Promise(() => {})
    return Buffer.from(answer)
  }

  async close(): Promise<void> {}
}

export class Bench implements Host {
  readonly kind = 'companion' as const
  readonly base: string
  readonly store: DiskStore
  second: DiskStore | null = null
  usb = new MockFastboot()
  corrupt: { at: number; inbound: boolean }[] = []
  dropAfter: number | null = null
  sent = 0
  flipped = 0
  longest = 0
  readonly root: string
  private received = 0
  private column = 0

  constructor(from?: Bench) {
    this.root = mkdtempSync(join(tmpdir(), 'opendot-bench-'))
    this.base = join(this.root, 'device')
    if (from) cpSync(from.root, this.root, { recursive: true, verbatimSymlinks: true })
    else cpSync(template, this.base, { recursive: true, verbatimSymlinks: true })
    this.store = new DiskStore(join(this.root, 'session'))
  }

  unconfirmed(): string[] {
    return []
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
    const child = spawn('python3', [device, 'serial', this.base], { stdio: ['pipe', 'pipe', 'inherit'] })
    let lost = (): void => {}
    let alive = true
    const gone = (): void => {
      if (alive) lost()
      alive = false
    }
    child.on('exit', gone)
    child.stdin.on('error', gone)
    return {
      send: async (data) => {
        if (!alive) throw new Error('closed')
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
        if (!child.stdin.write(copy)) await new Promise((resolve) => child.stdin.once('drain', resolve))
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

  async openUsb(): Promise<UsbPipe> {
    return this.usb
  }

  tuning() {
    return { root: join(this.base, 'root'), idle: 15000, poll: 50 }
  }

  engine(): Promise<Engine> {
    return Engine.open(this, this.tuning())
  }

  async files(engine: Engine): Promise<void> {
    const from = join(this.base, 'package')
    const put = async (role: string, data: Uint8Array): Promise<void> => engine.putFile(role, bytesSource(new Uint8Array(data)))
    await put('uboot', readFileSync(join(this.base, 'uboot')))
    await put('approved', this.approved())
    await put('package/SHA256SUMS', readFileSync(join(from, 'SHA256SUMS')))
    for (const version of this.versions()) {
      for (const file of readdirSync(join(from, version))) await put(`package/${version}/${file}`, readFileSync(join(from, version, file)))
    }
  }

  versions(): [string, string] {
    return readdirSync(join(this.base, 'package')).filter((name) => name !== 'SHA256SUMS').sort() as [string, string]
  }

  approved(): Uint8Array {
    const builds = this.versions().map((version) => {
      const read = (file: string): Uint8Array<ArrayBuffer> => new Uint8Array(readFileSync(join(this.base, 'package', version, file)))
      const digest = (data: Uint8Array<ArrayBuffer>) => ({ bytes: data.length, sha256: sha(data), full: '' })
      return { version, fit: digest(read('cannoli-612.itb')), system: digest(read('system-cannoli-base.sqfs')) }
    })
    return Buffer.from(approvedText(7, builds as never, seed(1)))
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
    return readFileSync(join(this.base, 'mac'), 'utf8')
  }

  report(engine: Engine, trial?: string): string {
    return this.sim('boot', engine.snapshot().nonce, ...(trial ? [trial] : []))
  }

  async drive(engine: Engine, until?: string): Promise<void> {
    for (;;) {
      const { at, position } = engine.snapshot()
      const step = plan.forward[position] as (typeof plan.forward)[number]
      if (step.id === until || step.kind === 'finish') return
      await this.next(engine, at, step)
    }
  }

  async next(engine: Engine, at: string, step: (typeof plan.forward)[number]): Promise<void> {
    const act = (input: StepInput = {}): Promise<string | null> => engine.act({ type: 'step', at, input })
    switch (step.kind) {
      case 'confirm':
        await act({ confirm: step.confirm ?? [] })
        return
      case 'report': {
        const trial = step.command === 'try-a' ? 'a' : step.command === 'try-b-helper' ? 'b' : undefined
        await act({ report: this.report(engine, trial), cut: step.cold ?? false })
        return
      }
      case 'extract':
        await act()
        return
      case 'copy':
        await act({ phrase: 'ONE COPY' })
        return
      case 'package': {
        await this.files(engine)
        const [versionA, versionB] = this.versions()
        await act({ versionA, versionB, ubootSha: sha(new Uint8Array(readFileSync(join(this.base, 'uboot')))) })
        return
      }
      case 'keys': {
        if (!engine.snapshot().keys) {
          for (const [name, data] of Object.entries(this.publicKeys())) await engine.putFile(`public/${name}`, bytesSource(new Uint8Array(Buffer.from(data))))
          await engine.act({ type: 'keys', at, mode: 'import' })
        }
        await act({ mac: this.mac(), name: 'kitchen' })
        return
      }
      case 'dryrun':
        this.usb = new MockFastboot()
        this.usb.dry = `rec=${engine.snapshot().seq! + 3} fc=0 slot=b act=BOOT fit=ok`
        await engine.act({ type: 'link', link: 'fastboot' })
        await act()
        return
      case 'attach':
        await engine.act({ type: 'link', link: 'serial' })
        await act()
        return
      default:
        if (engine.snapshot().link !== 'serial') await engine.act({ type: 'link', link: 'serial' })
        await act()
    }
  }

  async goBack(engine: Engine): Promise<void> {
    const at = (): string => engine.snapshot().at
    if (engine.snapshot().mode === 'forward') await engine.act({ type: 'rollback', at: at(), input: { phrase: 'GO BACK' } })
    if (engine.snapshot().rollback === 'write') {
      if (engine.snapshot().link !== 'serial') await engine.act({ type: 'link', link: 'serial' })
      await engine.act({ type: 'rollback', at: at(), input: {} })
    }
    await engine.act({ type: 'rollback', at: at(), input: { report: this.report(engine), cut: true } })
  }

  dispose(): void {
    rmSync(this.root, { recursive: true, force: true })
  }
}

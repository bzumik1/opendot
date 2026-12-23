import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { mkdir, open, rename, rm } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import type { Host, StepInput } from '../src/core/backend'
import { sha } from '../src/core/bytes'
import { Engine } from '../src/core/engine'
import type { UsbPipe } from '../src/core/fastboot'
import { stepAt, type Step } from '../src/core/plan'
import { bytesSource, type Source, type Store } from '../src/core/store'
import { Device, MockFastboot } from './device'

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

export class Bench extends Device implements Host {
  readonly kind = 'companion' as const
  readonly store: DiskStore
  second: DiskStore | null = null
  pair = false

  constructor(from?: Bench) {
    super(from)
    this.store = new DiskStore(join(this.root, 'session'))
    this.pair = from?.pair ?? false
  }

  ubootSums(): StepInput {
    const sum = (name: string): string => sha(new Uint8Array(readFileSync(join(this.base, name))))
    return this.pair ? { ubootShaA: sum('uboot_a.fit'), ubootShaB: sum('uboot_b.fit') } : { ubootSha: sum('uboot') }
  }

  unconfirmed(): string[] {
    return []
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
    for (const [role, file] of this.pair ? [['uboot_a', 'uboot_a.fit'], ['uboot_b', 'uboot_b.fit']] : [['uboot', 'uboot']]) {
      await put(role as string, readFileSync(join(this.base, file as string)))
    }
    await put('approved', this.approved())
    await put('package/SHA256SUMS', readFileSync(join(from, 'SHA256SUMS')))
    for (const version of this.versions()) {
      for (const file of readdirSync(join(from, version))) await put(`package/${version}/${file}`, readFileSync(join(from, version, file)))
    }
  }

  report(engine: Engine, trial?: string): string {
    return this.sim('boot', engine.snapshot().nonce, ...(trial ? [trial] : []))
  }

  async drive(engine: Engine, until?: string): Promise<void> {
    for (;;) {
      const { at, position, pair } = engine.snapshot()
      const step = stepAt(position, pair)
      if (step.id === until || step.kind === 'finish') return
      await this.next(engine, at, step)
    }
  }

  async next(engine: Engine, at: string, step: Step): Promise<void> {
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
        await act({ versionA, versionB, ...this.ubootSums() })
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
}

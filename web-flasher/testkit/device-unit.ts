import { chmodSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import type { Bytes } from '../src/core/bytes'
import type { Port } from '../src/core/od1'
import { PACKAGE_FILES } from '../src/core/package'
import type { Plan } from '../src/core/plan'
import { inspectPair } from '../src/core/uboot'
import { Device } from './device'
import type { ReleaseKit } from './release-kit'
import { TEST_KEY } from './web-release'
import type { Unit } from './web-world'

const VERSION = '0.9.1-a'

export class DeviceUnit extends Device implements Unit {
  readonly commands: string[] = []

  constructor(from?: Device, fault?: string, script?: string) {
    super(from)
    if (from) return
    this.sim('factory', ...(script ? [fault ?? '-', script] : fault ? [fault] : []))
    const dmesg = join(this.base, 'root/bin/dmesg')
    writeFileSync(dmesg, "#!/bin/sh\necho 'no deadman, the watchdog is fed until a reset'\n")
    chmodSync(dmesg, 0o755)
  }

  get rules(): Plan {
    return { ...(JSON.parse(this.file('plan.json').toString()) as Plan), releaseKeys: [TEST_KEY] }
  }

  get tuning() {
    return { root: join(this.base, 'root'), idle: 60000, poll: 50 }
  }

  file(name: string): Buffer {
    return readFileSync(join(this.base, name))
  }

  kit(): ReleaseKit {
    const read = (name: string): Bytes => new Uint8Array(this.file(name))
    const files = new Map<string, Bytes>(PACKAGE_FILES.map((name) => [name, read(`package/${VERSION}/${name}`)]))
    const [a, b] = [read('uboot_a.fit'), read('uboot_b.fit')]
    for (const [role, name] of [['flasher', 'flasher.itb'], ['reboot-arg', 'helper'], ['sums', 'package/SHA256SUMS']] as const) files.set(role, read(name))
    files.set('uboot_a', a)
    files.set('uboot_b', b)
    files.set('approved', new Uint8Array(this.approved()))
    return { files, stamps: inspectPair(a, b) }
  }

  boot(): string {
    return this.file('root/proc/sys/kernel/random/boot_id').toString().trim()
  }

  installed(): boolean {
    return this.volume('uboot_a').equals(this.file('uboot_a.fit'))
  }

  restart(): void {
    this.power()
  }

  async open(): Promise<Port> {
    const port = await this.openSerial()
    return {
      ...port,
      send: (data, ready) => {
        for (const found of new TextDecoder().decode(data).matchAll(/od1\.sh [0-9a-f]+ [0-9a-f]{8} flash (.*)/g)) this.commands.push(found[1] as string)
        return port.send(data, ready)
      },
    }
  }

  report(nonce: string): string | null {
    try {
      return this.sim('boot', nonce).trim()
    } catch {
      return null
    }
  }

  tryA(): void {
    this.sim('try-a')
  }
}

import { spawn } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { sha } from '../src/core/bytes'
import { Device, type Child } from '../testkit/device'
import { device } from '../testkit/setup'

export class Bench extends Device {
  pair = false

  protected override start(): Child {
    mkdirSync(join(this.base, 'root', 'run'), { recursive: true })
    return spawn('unshare', ['-rm', 'sh', '-c', 'mount --bind "$1/root/run" /run && exec python3 "$2" serial "$1"', 'sh', this.base, device], {
      stdio: ['pipe', 'pipe', 'inherit'],
    })
  }

  report(nonce: string, trial?: string): string {
    return this.sim('boot', nonce, ...(trial ? [trial] : [])).trim()
  }

  baselineSeq(report: string): number {
    const found = /seq=([0-9a-f]{8})/.exec(report)
    return parseInt(found?.[1] ?? '0', 16)
  }

  decide(line: string): void {
    this.usb.dry = line
    writeFileSync(join(this.base, 'dry'), line)
  }

  packageDir(): string {
    return join(this.base, 'package')
  }

  uboots(): { suffix: string; path: string; sum: string }[] {
    const files = this.pair ? [[' for copy A', 'uboot_a.fit'], [' for copy B', 'uboot_b.fit']] : [['', 'uboot']]
    return files.map(([suffix = '', name = '']) => {
      const path = join(this.base, name)
      return { suffix, path, sum: sha(new Uint8Array(readFileSync(path))) }
    })
  }
}

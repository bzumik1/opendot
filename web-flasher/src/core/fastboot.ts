import { utf8 } from './bytes'
import { plan } from './plan'
import { digestSource, type Source } from './store'
import { LinkLost, Stop } from './stop'

export interface UsbPipe {
  send(data: Uint8Array): Promise<void>
  receive(length: number): Promise<Uint8Array>
  close(): Promise<void>
}

const BLOCK = 262144
const MAX_INFO = 1024

export interface FastbootInfo {
  product: string
  build: string
  level: string
  maxDownload: number
}

export class Fastboot {
  private readonly pipe: UsbPipe
  constructor(pipe: UsbPipe) {
    this.pipe = pipe
  }

  private async reply(limit = 60000): Promise<{ kind: string; value: string }> {
    for (let infos = 0; infos <= MAX_INFO; infos++) {
      let timer: ReturnType<typeof setTimeout> | undefined
      const timeout = new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new LinkLost('U-Boot did not answer.')), limit)
      })
      try {
        const data = await Promise.race([this.pipe.receive(64), timeout])
        const line = String.fromCharCode(...data.subarray(0, 64))
        const kind = line.slice(0, 4)
        const value = line.slice(4).replace(/\0+$/, '')
        if (kind === 'INFO') continue
        if (kind !== 'OKAY' && kind !== 'FAIL' && kind !== 'DATA') throw new Stop('E_FASTBOOT', 'U-Boot sent an unknown answer.')
        return { kind, value }
      } finally {
        clearTimeout(timer)
      }
    }
    throw new Stop('E_FASTBOOT', 'U-Boot sent too many messages.')
  }

  async command(line: string, limit?: number): Promise<string> {
    if (line.length > 64) throw new Stop('E_LINE', 'A fastboot command is too long.')
    await this.pipe.send(utf8(line))
    const { kind, value } = await this.reply(limit)
    if (kind !== 'OKAY') throw new Stop('E_FASTBOOT', `U-Boot refused ${line.split(':')[0]}: ${value}`)
    return value
  }

  async variable(name: string): Promise<string> {
    return this.command(`getvar:${name}`)
  }

  async gate(): Promise<FastbootInfo> {
    const product = await this.variable('product')
    if (product !== plan.device.gate.product) throw new Stop('E_DEVICE', 'This device is not an Echo Dot 5th generation in OpenDot U-Boot.')
    const build = await this.variable('opendot-build')
    if (!build.startsWith(plan.device.gate['opendot-build'])) {
      throw new Stop('E_DEVICE', 'This U-Boot is not the RAM build that can load the flasher.')
    }
    const level = await this.variable('opendot-el')
    if (level !== plan.device.gate['opendot-el']) throw new Stop('E_DEVICE', 'U-Boot runs at another exception level than the flasher needs.')
    const maxDownload = Number(await this.variable('max-download-size'))
    if (!Number.isInteger(maxDownload) || maxDownload <= 0) throw new Stop('E_DEVICE', 'U-Boot gave no download limit.')
    return { product, build, level, maxDownload }
  }

  private async download(image: Source, maxDownload: number, progress?: (done: number) => void): Promise<void> {
    if (image.size > maxDownload || image.size > plan.limits.maxFit) throw new Stop('E_SIZE', 'The flasher image is larger than U-Boot accepts.')
    const size = image.size.toString(16).padStart(8, '0')
    await this.pipe.send(utf8(`download:${size}`))
    const answer = await this.reply()
    if (answer.kind !== 'DATA' || answer.value !== size) throw new Stop('E_FASTBOOT', `U-Boot refused the image: ${answer.value}`)
    for (let at = 0; at < image.size; at += BLOCK) {
      const data = await image.read(at, Math.min(BLOCK, image.size - at))
      await this.pipe.send(data)
      progress?.(at + data.length)
    }
    const done = await this.reply()
    if (done.kind !== 'OKAY') throw new Stop('E_FASTBOOT', `U-Boot did not take the image: ${done.value}`)
  }

  async boot(image: Source, progress?: (done: number) => void): Promise<void> {
    const info = await this.gate()
    for (const name of ['opendot-ab', 'opendot-oem']) {
      const value = await this.variable(name).catch((error: unknown) => {
        if (error instanceof LinkLost) throw error
        return ''
      })
      if (value !== '' && value !== '-') {
        throw new Stop('E_POWER', 'This U-Boot has already looked at the flash. Cut the power for 10 seconds and load U-Boot again.')
      }
    }
    const { sha256 } = await digestSource(image)
    if (!plan.flasherFits.includes(sha256)) throw new Stop('E_PACKAGE', 'This is not a flasher image that this version knows.')
    await this.download(image, info.maxDownload, progress)
    await this.command('boot')
  }

  async dryRun(seq: number): Promise<string> {
    await this.gate()
    await this.command('oem board:ab-dryrun', 120000)
    const value = await this.variable('opendot-ab')
    const words = new Map(value.split(' ').map((word) => word.split('=') as [string, string]))
    if (words.get('slot') !== 'b' || words.get('act') !== 'BOOT' || words.get('fit') !== 'ok' || words.get('rec') !== String(seq) || words.get('fc') !== '0') {
      throw new Stop('E_DRYRUN', `The dry run did not choose slot B from record ${seq}: ${value}`)
    }
    return value
  }

  async close(): Promise<void> {
    await this.pipe.close()
  }
}

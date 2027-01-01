import { nonce, utf8 } from '../bytes'
import type { Clock } from '../clock'
import type { Port } from '../od1'
import { plan } from '../plan'
import { LinkLost, Stop } from '../stop'

const PROMPT_LIMIT = 5000
const ANSWER_LIMIT = 20000
const KEPT = 65536
const LOGIN = /login: $/
const SHELL = /[#$] $/

const plain = (text: string): string => text.replace(/\u001b\[[0-9;?]*[A-Za-z]/g, '')

export class Console {
  private readonly port: Port
  private readonly clock: Clock
  private heard = ''
  private lost = false
  private wake = (): void => {}

  constructor(port: Port, clock: Clock) {
    this.port = port
    this.clock = clock
    port.onData((data) => {
      this.heard = (this.heard + Array.from(data, (byte) => String.fromCharCode(byte)).join('')).slice(-KEPT)
      this.wake()
    })
    port.onLost(() => {
      this.lost = true
      this.wake()
    })
  }

  private async until(found: (text: string) => boolean, limit: number): Promise<string | null> {
    const end = this.clock.now() + limit
    for (;;) {
      const text = plain(this.heard)
      if (found(text)) return text
      if (this.lost) throw new LinkLost()
      const left = end - this.clock.now()
      if (left <= 0) return null
      await new Promise<void>((resolve) => {
        const stop = this.clock.after(left, resolve)
        this.wake = () => {
          stop()
          resolve()
        }
      })
    }
  }

  private async type(line: string): Promise<void> {
    if (line.length >= plan.limits.shellLineBytes || /[^\x20-\x7e]/.test(line)) throw new Stop('E_LINE', 'A command line for the Echo is too long.')
    this.heard = ''
    await this.port.send(utf8(`${line}\n`))
  }

  private async enter(): Promise<boolean> {
    await this.type('')
    const greeting = await this.until((text) => LOGIN.test(text) || SHELL.test(text), PROMPT_LIMIT)
    if (greeting === null) return false
    if (!LOGIN.test(greeting)) return true
    await this.type('root')
    return (await this.until((text) => SHELL.test(text), PROMPT_LIMIT)) !== null
  }

  async run(command: string): Promise<string | null> {
    if (!(await this.enter())) return null
    const mark = nonce()
    await this.type(`${command}; echo OD1R''${mark}`)
    return this.until((text) => text.includes(`OD1R${mark}`), ANSWER_LIMIT)
  }
}

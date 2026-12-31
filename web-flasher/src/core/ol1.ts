import { base64, crc32, nonce, utf8 } from './bytes'
import { realClock, type Clock } from './clock'
import type { Port } from './od1'
import { digestSource, type Source } from './store'
import { LinkLost, Stop } from './stop'

export const LOADER_BUILD = 'web-loader'

const PRODUCT = 'cannoli'
const LEVEL = '3'
const LINE_MAX = 16384
const LINE_MIN = 1024
const FRAME = 64
const BUFFER = 65536
const TRIES = 5
const HELLO_TRIES = 10
const SECOND = 1000
const FIELDS = ['boot', 'product', 'build', 'el', 'max', 'line', 'state', 'nand', 'dryrun']
const STATES = ['empty', 'loading', 'ready', 'booting', 'failed'] as const
const NANDS = ['untouched', 'busy', 'read'] as const

export type LoaderState = (typeof STATES)[number]
export type Nand = (typeof NANDS)[number]

export interface LoaderHello {
  boot: string
  build: string
  max: number
  line: number
  state: LoaderState
  ready: string | null
  nand: Nand
  trial: string | null
}

interface Answer {
  ok: boolean
  words: string[]
}

const damaged = (): Stop => new Stop('E_LOADER', 'The start program on the Echo gave an answer that does not fit.')

const silent = (): Stop => new Stop('E_TIMEOUT', 'The start program on the Echo did not answer in time.')

const power = (): Stop =>
  new Stop('E_POWER', 'The start program has already looked at the flash. Cut the power for 10 seconds and start again.')

const decimal = (word = ''): number => {
  const value = /^(0|[1-9]\d{0,15})$/.test(word) ? Number(word) : -1
  if (value < 0 || !Number.isSafeInteger(value)) throw damaged()
  return value
}

const isSha = (word: string | undefined): word is string => word !== undefined && /^[0-9a-f]{64}$/.test(word)

export const framed = (body: string): string => `${body} ${crc32(utf8(body)).toString(16).padStart(8, '0')}\n`

export const unframed = (line: string): string | null => {
  const at = line.lastIndexOf(' ')
  return at > 0 && `${line}\n` === framed(line.slice(0, at)) ? line.slice(0, at) : null
}

export const goodTrial = (fields: string[], seq: number): boolean => {
  const found = new Map(fields.map((field) => field.split('=') as [string, string]))
  return found.get('slot') === 'b' && found.get('act') === 'BOOT' && found.get('fit') === 'ok' && found.get('rec') === String(seq) && found.get('fc') === '0'
}

const helloOf = (words: string[]): LoaderHello => {
  const values = words.map((word, i) => {
    const key = `${FIELDS[i]}=`
    if (!word.startsWith(key)) throw damaged()
    return word.slice(key.length)
  })
  const [boot = '', product, build = '', level, max, line, state = '', nand = '', trial = ''] = values
  if (values.length !== FIELDS.length || !/^[0-9a-f]{32}$/.test(boot) || build === '' || trial === '') throw damaged()
  if (product !== PRODUCT || !build.startsWith(LOADER_BUILD) || level !== LEVEL) {
    throw new Stop('E_DEVICE', 'This device is not an Echo Dot 5th generation in the start program of this installer.')
  }
  const [kind = '', ready, more] = state.split(':')
  const known = STATES.find((one) => one === kind)
  const touched = NANDS.find((one) => one === nand)
  if (!known || !touched || more !== undefined || (known === 'ready' ? !isSha(ready) : ready !== undefined)) throw damaged()
  const size = decimal(line)
  if (size < LINE_MIN) throw damaged()
  return { boot, build, max: decimal(max), line: size, state: known, ready: ready ?? null, nand: touched, trial: trial === '-' ? null : trial }
}

export class Ol1 {
  private readonly port: Port
  private readonly clock: Clock
  private session = ''
  private id = 0
  private partial = ''
  private lost = false
  private known: LoaderHello | null = null
  private waiting: ((answer: Answer | null) => void) | null = null

  constructor(port: Port, clock: Clock = realClock) {
    this.port = port
    this.clock = clock
    port.onData((data) => this.take(data))
    port.onLost(() => {
      this.lost = true
      this.waiting?.(null)
    })
  }

  private take(data: Uint8Array): void {
    let chunk = ''
    for (let at = 0; at < data.length; at += 8192) chunk += String.fromCharCode(...data.subarray(at, at + 8192))
    const lines = (this.partial + chunk).split('\n')
    this.partial = (lines.pop() as string).slice(-BUFFER)
    for (const line of lines) {
      const body = unframed(line)
      if (body === null) continue
      const [head, session, id, verdict, ...words] = body.split(' ')
      if (head !== 'OL1' || session !== this.session || id !== String(this.id) || (verdict !== 'OK' && verdict !== 'ERR')) continue
      this.waiting?.({ ok: verdict === 'OK', words })
    }
  }

  private answer(limit: number): Promise<Answer | null> {
    return new Promise((resolve) => {
      const done = (answer: Answer | null): void => {
        stop()
        this.waiting = null
        resolve(answer)
      }
      const stop = this.clock.after(limit, () => done(null))
      this.waiting = done
      if (this.lost) done(null)
    })
  }

  private async ask(command: string, limit: number, tries: number, ready?: () => void): Promise<Answer> {
    this.id += 1
    const line = utf8(framed(`ol1 ${this.session} ${this.id} ${command}`))
    for (let i = 0; i < tries; i++) {
      if (this.lost) throw new LinkLost()
      const answered = this.answer(limit)
      await this.port.send(line, ready)
      const answer = await answered
      if (answer) return answer
    }
    if (this.lost) throw new LinkLost()
    throw silent()
  }

  private refused({ words: [code = ''] }: Answer): Stop {
    if (code === 'SESSION') return new LinkLost()
    if (code === 'POWER') return power()
    if (code === 'HASH') return new Stop('E_HASH', 'The start program did not get the installer system as it was sent.')
    return new Stop('E_LOADER', `The start program on the Echo refused a step (${/^[A-Z]{1,10}$/.test(code) ? code : 'unknown'}).`)
  }

  private async must(command: string, limit: number, tries = TRIES, ready?: () => void): Promise<string[]> {
    const answer = await this.ask(command, limit, tries, ready)
    if (!answer.ok) throw this.refused(answer)
    return answer.words
  }

  async hello(): Promise<LoaderHello> {
    this.session = nonce()
    this.id = 0
    this.known = null
    if (this.lost) throw new LinkLost()
    await this.port.send(Uint8Array.from([0, 0x0a]))
    this.known = helloOf(await this.must('HELLO', SECOND, HELLO_TRIES))
    return this.known
  }

  private open(): LoaderHello {
    if (!this.known) throw new Stop('E_STATE', 'The start program was not greeted yet.')
    return this.known
  }

  async load(image: Source, allowed: string[], progress?: (done: number, total: number) => void): Promise<string> {
    const { max, line, nand, ready } = this.open()
    if (nand !== 'untouched') throw power()
    const { sha256 } = await digestSource(image)
    if (!allowed.includes(sha256)) throw new Stop('E_PACKAGE', 'This is not an installer system that this page knows.')
    if (ready === sha256) return sha256
    if (image.size < 1 || image.size > max) throw new Stop('E_SIZE', 'The installer system is larger than the Echo can take.')
    if ((await this.must(`LOAD ${image.size} ${sha256}`, SECOND)).join(' ') !== '0') throw damaged()
    const piece = Math.floor((Math.min(line, LINE_MAX) - FRAME) / 4) * 3
    for (let at = 0; at < image.size; ) {
      const data = await image.read(at, Math.min(piece, image.size - at))
      const next = at + data.length
      const [found, more] = await this.must(`DATA ${at} ${base64(data)}`, 2 * SECOND)
      if (data.length < 1 || decimal(found) !== next || more !== undefined) throw damaged()
      at = next
      progress?.(at, image.size)
    }
    if ((await this.must('CHECK', 10 * SECOND)).join(' ') !== sha256) throw damaged()
    return sha256
  }

  async boot(sha256: string, ready?: () => void): Promise<'confirmed' | 'unknown'> {
    if (this.open().nand !== 'untouched') throw power()
    try {
      await this.must(`BOOT ${sha256}`, 2 * SECOND, 1, ready)
      return 'confirmed'
    } catch (error) {
      if (error instanceof LinkLost || (error instanceof Stop && error.code === 'E_TIMEOUT')) return 'unknown'
      throw error
    }
  }

  async trial(seq: number): Promise<void> {
    this.open()
    const fields = await this.must('DRYRUN', 120 * SECOND, 1)
    if (!goodTrial(fields, seq)) {
      throw new Stop('E_DRYRUN', `The trial did not choose the new system from note ${seq}: ${fields.join(' ').slice(0, 200)}`)
    }
  }

  close(): Promise<void> {
    return this.port.close()
  }
}

export const storedTrial = ({ trial }: LoaderHello, seq: number): boolean => trial !== null && goodTrial(trial.split(','), seq)

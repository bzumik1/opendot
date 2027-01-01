import { concat, sha, type Bytes } from './bytes'
import { realClock, type Clock } from './clock'
import { antiRollback, isFit } from './fdt'
import type { Port } from './od1'
import { LinkLost, Stop } from './stop'

const ADDRESS = 0x00200000
const JUMP = 0xd5
const JUMP_ARGUMENT = Uint8Array.of(0xff, 0xff, 0xff, 0xff)
const SEND_IMAGE = 0xd7
const MAX_IMAGE = 2 * 1024 * 1024
const CHUNK = 8192
const ROLLBACK_VERSION = 2
const ATTEMPTS = 6
const RECEIVE_LIMIT = 4096
const BUFFER_LIMIT = 65536
const BYTE_WAIT = 500
const STATUS_WAIT = 1000
const CHECKSUM_WAIT = 3000
const WRITE_WAIT = 3000
const DRAIN = 1
const SETTLE = 50

const CLOSED = 'The download window of the Echo closed or it did not take a command. The image was not started. Unplug the cable, plug it in again and retry.'

const refusal = (message: string): Stop => new Stop('E_BL2', message)

const refuse = (message: string): never => {
  throw refusal(message)
}

export class RamImage {
  readonly #data: Bytes

  private constructor(data: Bytes) {
    this.#data = data
  }

  get size(): number {
    return this.#data.length
  }

  copy(): Bytes {
    return this.#data.slice()
  }

  static of(given: Bytes, sha256: string): RamImage {
    const data = given.slice()
    if (data.length === 0 || data.length > MAX_IMAGE) refuse('The image was refused: it is empty or larger than 2 MiB.')
    if (sha(data) !== sha256) refuse('The image was refused: it is not the expected file (SHA-256 differs).')
    if (!isFit(data)) refuse('The image was refused: it is not a FIT.')
    let versions: number[] = []
    try {
      versions = antiRollback(data)
    } catch (error) {
      refuse(`The image was refused: its FIT is damaged (${(error as Error).message}).`)
    }
    if (versions.length === 0 || versions.some((version) => version !== ROLLBACK_VERSION)) {
      refuse(`The image was refused: it must carry anti-rollback version ${ROLLBACK_VERSION} and no other.`)
    }
    return new RamImage(data)
  }
}

const checksum = (data: Uint8Array): Uint8Array => {
  let value = 0
  for (let at = 0; at < data.length; at += 2) value ^= (data[at] as number) | ((data[at + 1] ?? 0) << 8)
  return Uint8Array.of(value >> 8, value & 0xff)
}

type Reply = 'right' | 'wrong' | 'silent'

class Line {
  private queue: number[] = []
  private lost = false
  private wake: () => void = () => {}
  private drop: () => void = () => {}
  private readonly port: Port
  private readonly clock: Clock

  constructor(port: Port, clock: Clock) {
    this.port = port
    this.clock = clock
    port.onData((data) => {
      for (const byte of data) {
        if (this.queue.length >= BUFFER_LIMIT) break
        this.queue.push(byte)
      }
      this.wake()
    })
    port.onLost(() => {
      this.lost = true
      this.wake()
      this.drop()
    })
  }

  sleep(ms: number): Promise<void> {
    return new Promise((resolve) => this.clock.after(ms, resolve))
  }

  async write(data: Uint8Array): Promise<void> {
    if (this.lost) throw new LinkLost()
    const end = await new Promise<'sent' | 'lost' | 'late'>((resolve) => {
      const stop = this.clock.after(WRITE_WAIT, () => resolve('late'))
      const finish = (result: 'sent' | 'lost'): void => {
        stop()
        resolve(result)
      }
      this.drop = () => void this.clock.after(0, () => finish('lost'))
      this.port.send(data).then(
        () => finish('sent'),
        () => finish('lost'),
      )
    })
    this.drop = () => {}
    if (end === 'lost') throw new LinkLost()
    if (end === 'late') refuse('The Echo stopped taking data. Unplug the power and retry.')
  }

  private async next(deadline: number): Promise<number | null> {
    for (;;) {
      const left = deadline - this.clock.now()
      if (left <= 0) return null
      const byte = this.queue.shift()
      if (byte !== undefined) return byte
      if (this.lost) throw new LinkLost()
      await new Promise<void>((resolve) => {
        const stop = this.clock.after(left, resolve)
        this.wake = () => {
          stop()
          resolve()
        }
      })
    }
  }

  async find(wanted: number, limit: number): Promise<boolean> {
    const deadline = this.clock.now() + limit
    for (let count = 0; count < RECEIVE_LIMIT; count++) {
      const byte = await this.next(deadline)
      if (byte === wanted) return true
      if (byte === null) break
    }
    return false
  }

  async reply(wanted: Uint8Array, limit: number): Promise<Reply> {
    const deadline = this.clock.now() + limit
    for (const expected of wanted) {
      const byte = await this.next(deadline)
      if (byte === null) return 'silent'
      if (byte !== expected) return 'wrong'
    }
    return 'right'
  }

  async drain(): Promise<void> {
    await this.sleep(DRAIN)
    if (this.lost) throw new LinkLost()
    this.queue = []
  }

  async require(wanted: Uint8Array, limit: number, otherwise: string): Promise<void> {
    if ((await this.reply(wanted, limit)) !== 'right') refuse(otherwise)
  }

  async exchange(data: Uint8Array, answer: Uint8Array = data): Promise<void> {
    await this.write(data)
    await this.require(answer, BYTE_WAIT, CLOSED)
  }
}

const greet = async (line: Line): Promise<void> => {
  for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
    if (attempt > 0) {
      await line.drain()
      await line.sleep(SETTLE)
    }
    await line.write(Uint8Array.of(0xa0))
    if (await line.find(0x5f, BYTE_WAIT)) return
  }
  refuse('The download window of the Echo closed before it answered. Nothing was sent. Unplug the cable, plug it in again and retry.')
}

export type Started = 'confirmed' | 'unknown'

const word = (value: number): Uint8Array => {
  const out = new Uint8Array(4)
  new DataView(out.buffer).setUint32(0, value)
  return out
}

export const send = async (port: Port, image: RamImage, tell: (done: number, total: number) => void, clock: Clock = realClock): Promise<Started> => {
  const data = image.copy()
  const line = new Line(port, clock)
  await greet(line)
  for (const byte of [0x0a, 0x50, 0x05]) await line.exchange(Uint8Array.of(byte), Uint8Array.of(~byte & 0xff))
  await line.exchange(Uint8Array.of(SEND_IMAGE))
  for (const value of [ADDRESS, data.length, 0]) await line.exchange(word(value))
  await line.require(Uint8Array.of(0, 0), STATUS_WAIT, 'The Echo refused the image before it was sent. Nothing was started.')
  let done = 0
  for (let at = 0; at < data.length; at += CHUNK) {
    const chunk = data.subarray(at, at + CHUNK)
    await line.write(chunk)
    done += chunk.length
    tell(done, data.length)
  }
  await line.require(checksum(data), CHECKSUM_WAIT, 'The Echo did not confirm that the image arrived undamaged. It was not started.')
  await line.require(Uint8Array.of(0, 0), STATUS_WAIT, 'The Echo refused the image after it was sent. It was not started.')
  await line.exchange(Uint8Array.of(JUMP))
  await line.write(JUMP_ARGUMENT)
  let reply: Reply
  try {
    reply = await line.reply(concat(JUMP_ARGUMENT, Uint8Array.of(0, 0)), STATUS_WAIT)
  } catch {
    return 'unknown'
  }
  if (reply === 'wrong') refuse('The Echo did not accept the order to start the image. The image was refused or the window closed.')
  return reply === 'right' ? 'confirmed' : 'unknown'
}

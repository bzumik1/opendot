import helper from '../../shared/od1.sh?raw'
import { base64, nonce, sha, unbase64, utf8, type Bytes } from './bytes'
import { plan } from './plan'
import { prefixDigest, READ_LIMIT, type Source } from './store'
import { LinkLost, Stop } from './stop'

export interface Port {
  send(data: Uint8Array, ready?: () => void): Promise<void>
  onData(listener: (data: Uint8Array) => void): void
  onLost(listener: () => void): void
  close(): Promise<void>
}

export interface Hello {
  boot: string
  memory: number
  flash: string
  attached: boolean
  rolling: string | null
  job: 'none' | 'running' | 'done' | 'lost'
}

export interface Mtd {
  index: number
  size: number
  erase: number
  write: number
  oob: number
  flags: string
  name: string
}

export interface Outcome {
  code: number | null
  lines: string[]
}

export interface Tuning {
  root: string
  idle: number
  poll: number
}

const LINE = plan.limits.lineBytes
const DATA_CHARS = 508
const INFO_LINES = 64
const NOISE_LINES = 65536
const NOISE_BYTES = 1048576
const JOB_STATES = ['none', 'running', 'done', 'lost']

class Failed extends Stop {}

const damaged = (): Failed => new Failed('E_HASH', 'The Echo sent a damaged answer.')

const silent = (): Failed => new Failed('E_TIMEOUT', 'The Echo did not answer in time.')

const decimal = (word = ''): number => (/^\+?\d+$/.test(word) ? Number(word) : -1)

const number = (word?: string): number => {
  const value = decimal(word)
  if (value < 0 || value >= 2 ** 64) throw damaged()
  return value
}

const memoryOf = (word: string): number => {
  const value = decimal(word)
  return value >= 0 && value < 2 ** 64 ? value : 0
}

const hexOffset = (word = ''): number => {
  const value = /^0x[0-9a-fA-F]+$/.test(word) ? Number(word) : -1
  if (value < 0 || !Number.isSafeInteger(value)) throw damaged()
  return value
}

const exitCode = (word: string): number | null => {
  const value = /^[+-]?\d+$/.test(word) ? Number(word) : NaN
  return value >= -(2 ** 31) && value < 2 ** 31 ? value : null
}

const LATIN = new TextDecoder('latin1')

const latin = (data: Uint8Array): string => {
  const text = LATIN.decode(data)
  if (!/[^\0-\x7f]/.test(text)) return text
  let exact = ''
  for (let i = 0; i < data.length; i += 8192) exact += String.fromCharCode(...data.subarray(i, i + 8192))
  return exact
}

export class Od1 {
  private readonly port: Port
  private readonly tuning: Tuning
  private lines: string[] = []
  private partial = ''
  private received = 0
  private wake: () => void = () => {}
  private lost = false
  private readonly dir: string

  constructor(port: Port, tuning: Partial<Tuning> = {}) {
    this.port = port
    this.tuning = { root: '', idle: 30000, poll: 500, ...tuning }
    this.dir = `${this.tuning.root}/run/od1`
    port.onData((data) => this.take(data))
    port.onLost(() => {
      this.lost = true
      this.wake()
    })
  }

  private take(data: Uint8Array): void {
    this.received += data.length
    const pieces = (this.partial + latin(data)).split(/[\r\n]+/)
    this.partial = (pieces.pop() ?? '').slice(-4096)
    this.lines.push(...pieces.filter((piece) => piece !== ''))
    this.wake()
  }

  private async line(idle = this.tuning.idle): Promise<string> {
    const from = this.received
    for (;;) {
      const next = this.lines.shift()
      if (next !== undefined) return next
      if (this.lost) throw new LinkLost()
      if (this.received - from > NOISE_BYTES) throw silent()
      const before = this.partial.length
      const timedOut = await new Promise<boolean>((resolve) => {
        const timer = setTimeout(() => resolve(true), idle)
        this.wake = () => {
          clearTimeout(timer)
          resolve(false)
        }
      })
      if (timedOut && this.lines.length === 0 && this.partial.length === before) {
        throw silent()
      }
    }
  }

  private async send(data: Uint8Array, ready?: () => void): Promise<void> {
    if (this.lost) throw new LinkLost()
    let refused = false
    const check = ready && ((): void => {
      try {
        ready()
      } catch (error) {
        refused = true
        throw error
      }
    })
    try {
      await this.port.send(data, check)
    } catch (error) {
      if (refused) throw error
      this.lost = true
      throw new LinkLost()
    }
  }

  private async type(command: string, ready?: () => void): Promise<void> {
    if (command.length >= LINE || /[^\x20-\x7e]/.test(command)) {
      throw new Stop('E_LINE', `A command line for the Echo has ${command.length + 1} bytes, the limit is ${LINE}.`)
    }
    await this.send(utf8(`${command}\n`), ready)
  }

  private async until(marker: string, idle?: number): Promise<string> {
    for (let skipped = 0; skipped <= NOISE_LINES; skipped++) {
      const line = await this.line(idle)
      const at = line.indexOf(marker)
      if (at >= 0) return line.slice(at + marker.length)
    }
    throw silent()
  }

  async sync(): Promise<void> {
    for (let attempt = 0; ; attempt++) {
      const mark = nonce()
      await this.send(Uint8Array.of(3, 10))
      await new Promise((resolve) => setTimeout(resolve, 100))
      await this.type(`echo OD1B''${mark}`)
      try {
        await this.until(`OD1B${mark}`, 3000)
        return
      } catch (error) {
        if (!(error instanceof Failed)) throw error
        if (attempt >= plan.limits.retries) {
          throw new Stop('E_SHELL', 'The Echo does not answer on this port. Is the flasher running and is it the right port?')
        }
      }
    }
  }

  private async ack(command: string): Promise<string> {
    const mark = nonce()
    await this.type(`${command}; echo OD1C''${mark}.$?`)
    return this.until(`OD1C${mark}.`)
  }

  async probe(): Promise<void> {
    await this.sync()
    const mark = nonce()
    await this.type(`echo OD1P''${mark}.$(command -v nanddump >/dev/null 2>&1 && t=$(command -v opendot-flash) && busybox sha256sum < "$t" | busybox cut -c1-64)`)
    if (!plan.flashTools.includes((await this.until(`OD1P${mark}.`)).slice(0, 64))) {
      throw new Stop('E_TOOL', 'What answers on the cable is not the installer system that this program knows.')
    }
  }

  async logHolds(text: string): Promise<boolean> {
    if (!/^[A-Za-z0-9 ,]+$/.test(text)) throw new Stop('E_ARGS', 'A command holds an unexpected character.')
    for (let attempt = 0; attempt <= plan.limits.retries; attempt++) {
      const mark = nonce()
      await this.type(`echo OD1W''${mark}.$(busybox dmesg 2>/dev/null | busybox grep -c '${text}')`)
      const count = decimal((await this.until(`OD1W${mark}.`)).trim())
      if (count >= 0) return count > 0
    }
    throw damaged()
  }

  async start(): Promise<Hello> {
    await this.sync()
    await this.ack('busybox stty sane -echo; busybox stty echo')
    const wanted = sha(utf8(helper))
    const file = `${this.dir}/od1.sh`
    for (let attempt = 0; ; attempt++) {
      const mark = nonce()
      await this.type(`echo OD1S''${mark}.$(busybox sha256sum < ${file} 2>/dev/null | busybox cut -c1-64)`)
      if ((await this.until(`OD1S${mark}.`)).startsWith(wanted)) break
      if (attempt >= plan.limits.retries) throw new Stop('E_HASH', 'The helper could not be copied to the Echo without errors.')
      await this.ack(`mkdir -p ${this.dir} && : > ${file}.b64`)
      const body = base64(utf8(helper))
      for (let at = 0; at < body.length; at += 360) {
        await this.ack(`printf %s ${body.slice(at, at + 360)} >> ${file}.b64`)
      }
      await this.ack(`busybox base64 -d ${file}.b64 > ${file}; rm -f ${file}.b64`)
    }
    const hello = await this.hello()
    if (!plan.flashTools.includes(hello.flash)) {
      throw new Stop('E_TOOL', 'The flasher on the Echo has another version of opendot-flash than this program knows.')
    }
    return hello
  }

  private async request(words: (string | number)[], idle?: number, ready?: () => void): Promise<{ mark: string; next: () => Promise<string[]> }> {
    const mark = nonce()
    const args = words.map(String)
    if (args.some((word) => !/^[A-Za-z0-9_./-]+$/.test(word))) throw new Stop('E_ARGS', 'A command holds an unexpected character.')
    const joined = args.join(' ')
    await this.type(`sh ${this.dir}/od1.sh ${mark} ${sha(utf8(joined)).slice(0, 8)} ${joined}`, ready)
    return {
      mark,
      next: async () => {
        const reply = (await this.until(`OD1 ${mark} `, idle)).split(' ')
        if (reply[0] === 'ERR') {
          throw new Failed(reply[1] ?? 'E_UNKNOWN', `The Echo refused "${args[0]}": ${reply.slice(1).join(' ')}`)
        }
        return reply
      },
    }
  }

  private async retry<T>(work: () => Promise<T>): Promise<T> {
    for (let attempt = 1; ; attempt++) {
      try {
        return await work()
      } catch (error) {
        const code = error instanceof Stop ? error.code : ''
        if (attempt >= plan.limits.retries || !['E_HASH', 'E_LINE', 'E_TIMEOUT'].includes(code)) throw error
        await this.sync()
      }
    }
  }

  async hello(): Promise<Hello> {
    return this.retry(async () => {
      const reply = await (await this.request(['hello'])).next()
      const values = new Map(reply.slice(1).map((word) => [word.slice(0, word.indexOf('=')), word.slice(word.indexOf('=') + 1)]))
      const get = (name: string): string => {
        const value = values.get(name)
        if (value === undefined) throw new Failed('E_HASH', 'The Echo sent a damaged answer.')
        return value
      }
      const job = get('job')
      if (!/^[0-9a-f-]{36}$/.test(get('boot')) || !JOB_STATES.includes(job)) {
        throw new Failed('E_HASH', 'The Echo sent a damaged answer.')
      }
      return {
        boot: get('boot'),
        memory: memoryOf(get('mem')),
        flash: get('flash'),
        attached: get('attached') === '1',
        rolling: get('rolling') === 'none' ? null : get('rolling').replaceAll('+', ' '),
        job: job as Hello['job'],
      }
    })
  }

  async mtds(): Promise<Mtd[]> {
    return this.retry(async () => {
      const { next } = await this.request(['mtd'])
      const out: Mtd[] = []
      for (;;) {
        const reply = await next()
        if (reply[0] === 'OK') break
        if (out.length >= INFO_LINES) throw damaged()
        const [, index, size, erase, write, oob, flags, name] = reply
        const at = number(index)
        if (at > 0xffffffff) throw damaged()
        out.push({
          index: at, size: number(size), erase: number(erase), write: number(write), oob: number(oob),
          flags: flags ?? '', name: name ?? '',
        })
      }
      return out.sort((a, b) => a.index - b.index)
    })
  }

  async stat(file: string, length?: number): Promise<{ size: number; sha256: string } | null> {
    try {
      return await this.retry(async () => {
        const reply = await (await this.request(length === undefined ? ['stat', file] : ['stat', file, length], 120000)).next()
        return { size: number(reply[1]), sha256: reply[2] ?? '' }
      })
    } catch (error) {
      if (error instanceof Stop && error.code === 'E_NOFILE') return null
      throw error
    }
  }

  async remove(file: string): Promise<void> {
    await this.retry(async () => (await this.request(['rm', file])).next())
  }

  private async putChunk(file: string, offset: number, data: Bytes): Promise<void> {
    const { next } = await this.request(['put', file, offset, data.length, sha(data)])
    if ((await next())[0] !== 'READY') throw new Failed('E_HASH', 'The Echo sent a damaged answer.')
    const body = base64(data)
    let block = ''
    for (let at = 0; at < body.length; at += DATA_CHARS) {
      const line = `:${body.slice(at, at + DATA_CHARS)}\n`
      if (line.length > LINE) throw new Stop('E_LINE', 'A data line is too long.')
      block += line
      if (block.length > 16000) {
        await this.send(utf8(block))
        block = ''
      }
    }
    await this.send(utf8(`${block}.\n`))
    const reply = await next()
    if (number(reply[1]) !== offset + data.length) throw damaged()
  }

  async put(file: string, source: Source, progress?: (done: number) => void): Promise<string> {
    const whole = await prefixDigest(source, source.size)
    const resume = async (): Promise<number> => {
      const present = await this.stat(file)
      if (!present) return 0
      if (present.size <= source.size && present.sha256 === (await prefixDigest(source, present.size))) return present.size
      await this.remove(file)
      return 0
    }
    for (let round = 1; ; round++) {
      let at = await resume()
      while (at < source.size) {
        const offset = at
        const data = await source.read(offset, Math.min(plan.limits.putChunk, source.size - offset))
        at = await this.retry(async () => {
          try {
            await this.putChunk(file, offset, data)
          } catch (error) {
            const have = error instanceof Failed && error.code === 'E_OFFSET' ? decimal(error.message.split(' ').pop()) : -1
            if (have !== offset + data.length) throw error
          }
          return offset + data.length
        })
        progress?.(at)
      }
      if ((await this.stat(file))?.sha256 === whole) return whole
      if (round >= plan.limits.retries) throw new Stop('E_HASH', 'A file could not be copied to the Echo without errors.')
      await this.remove(file)
    }
  }

  async get(file: string, size: number, sha256: string, progress?: (done: number) => void): Promise<Bytes> {
    if (!Number.isInteger(size) || size < 0) throw damaged()
    if (size > READ_LIMIT) throw new Failed('E_SIZE', 'The file on the Echo is larger than the program can save.')
    for (let round = 1; ; round++) {
      const out = new Uint8Array(size)
      for (let at = 0; at < size; ) {
        const offset = at
        const length = Math.min(plan.limits.getChunk, size - offset)
        const data = await this.retry(async () => {
          const { mark, next } = await this.request(['get', file, offset, length], 60000)
          const [kind, , sum] = await next()
          if (kind !== 'DATA') throw new Failed('E_HASH', 'The Echo sent a damaged answer.')
          const parts: string[] = []
          let room = Math.ceil(length / 3) * 4
          for (;;) {
            const line = await this.line()
            const end = line.indexOf(`OD1 ${mark} `)
            if (end >= 0) break
            room -= line.length
            if (room < 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(line)) throw new Failed('E_HASH', 'Data from the Echo was damaged.')
            parts.push(line)
          }
          let decoded: Bytes
          try {
            decoded = unbase64(parts.join(''))
          } catch {
            throw new Failed('E_HASH', 'Data from the Echo was damaged.')
          }
          if (decoded.length !== length || sha(decoded) !== sum) throw new Failed('E_HASH', 'Data from the Echo was damaged.')
          return decoded
        })
        out.set(data, offset)
        at += length
        progress?.(at)
      }
      if (sha(out) === sha256) return out
      if (round >= plan.limits.retries) throw new Stop('E_HASH', 'A file could not be read from the Echo without errors.')
    }
  }

  async nand(mtd: number, offset: number, length: number): Promise<{ size: number; sha256: string; ecc: number[] }> {
    return this.retry(async () => {
      const { next } = await this.request(['nand', mtd, offset, length], 120000)
      const ecc: number[] = []
      for (;;) {
        const reply = await next()
        if (reply[0] !== 'ECC') return { size: number(reply[1]), sha256: reply[2] ?? '', ecc }
        if (ecc.length >= Math.ceil(length / plan.limits.page)) throw damaged()
        ecc.push(hexOffset(reply[1]))
      }
    })
  }

  async drain(onLine?: (line: string) => void): Promise<Outcome | null> {
    let state = ''
    let code: number | null = null
    for (;;) {
      const polled = await this.retry(async () => {
        const { next } = await this.request(['poll'])
        let last = ''
        for (let logged = 0; ; logged++) {
          const reply = await next()
          if (reply[0] !== 'LOG') {
            const state = reply[1] ?? ''
            if (!JOB_STATES.includes(state)) throw damaged()
            return { state, code: reply[2] ?? '-', last }
          }
          if (logged >= INFO_LINES) throw damaged()
          last = reply.slice(1).join(' ')
        }
      })
      state = polled.state
      if (state === 'none') return null
      if (polled.last) onLine?.(polled.last)
      if (state === 'done' || state === 'lost') {
        code = state === 'done' ? exitCode(polled.code) : null
        break
      }
      await new Promise((resolve) => setTimeout(resolve, this.tuning.poll))
    }
    const info = await this.announced('log')
    const data = await this.get('log', info.size, info.sha256)
    await this.retry(async () => (await this.request(['reap'])).next())
    const lines = new TextDecoder().decode(data).split('\n').filter((line) => line !== '')
    return { code, lines }
  }

  async flash(args: string[], onLine?: (line: string) => void, ready?: (boot: string) => void): Promise<Outcome> {
    const { job, boot } = await this.hello()
    if (job !== 'none') throw new Stop('E_BUSY', 'The Echo still works on the last command.')
    try {
      await (await this.request(['flash', ...args], undefined, ready && (() => ready(boot)))).next()
    } catch (error) {
      if (!(error instanceof Failed) || error.code !== 'E_TIMEOUT') throw error
      await this.sync()
    }
    const outcome = await this.drain(onLine)
    if (!outcome) throw new Stop('E_NOJOB', 'The Echo did not start the command.')
    return outcome
  }

  path(file: string): string {
    return `${this.dir}/files/${file}`
  }

  async presave(): Promise<{ size: number; sha256: string; ota: boolean; mac: string | null }> {
    return this.retry(async () => {
      const reply = await (await this.request(['presave'], 60000)).next()
      return { size: number(reply[1]), sha256: reply[2] ?? '', ota: reply[3] === '1', mac: reply[4] === '-' ? null : (reply[4] ?? '') }
    })
  }

  async helper(): Promise<Bytes> {
    const info = await this.announced('helper')
    return this.get('reboot_arg', info.size, info.sha256)
  }

  private async announced(command: string): Promise<{ size: number; sha256: string }> {
    return this.retry(async () => {
      const reply = await (await this.request([command])).next()
      return { size: number(reply[1]), sha256: reply[2] ?? '' }
    })
  }

  async reboot(): Promise<void> {
    await (await this.request(['reboot'])).next()
  }

  async close(): Promise<void> {
    await this.port.close()
  }
}

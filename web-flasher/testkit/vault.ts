import { base64, concat, sha, unbase64, utf8, type Bytes } from '../src/core/bytes'
import type { Manifest } from '../src/core/journal'
import { Od1, type Port } from '../src/core/od1'
import { partPath } from '../src/core/backup'
import { bytesSource, type Source } from '../src/core/store'
import { backupOf, rules, signedRelease, table, type Backup, type Signature } from './archive'

export const BOOT = '00000000-0000-4000-8000-000000000000'
export const OTHER_BOOT = '11111111-1111-4111-8111-111111111111'
export const FILES = '/run/od1/files/'

export interface Command {
  name: string
  words: string[]
  path: string
}

export interface SoftEcho {
  od: Od1
  port: Port
  mtds: Manifest['mtds']
  asked: Command[]
  count(name: string, path?: string): number
  before: (command: Command) => unknown
  answer: (command: Command, lines: string[]) => string[]
  reading: (command: Command, data: Bytes, ecc: number[]) => { data: Bytes; ecc: number[] }
  log: Bytes
  files: Map<string, Bytes>
  unplug(): void
}

export const softEcho = (backup: Backup = backupOf(), mtds = backup.manifest.mtds): SoftEcho => {
  let listener: (data: Uint8Array) => void = () => {}
  let lost = (): void => {}
  let chunk: Bytes = new Uint8Array(0)
  let dead = false
  const asked: Command[] = []
  const files = new Map<string, Bytes>()
  let receiving: { path: string; mark: string; offset: number; body: string } | null = null

  const say = (text: string): void => {
    if (!dead) listener(utf8(`${text}\r\n`))
  }

  const flags = (index: number): string => (index === mtds.length - 1 ? '0x400' : '0x0')

  const answers = (command: Command): string[] => {
    const { name, words } = command
    if (name === 'mtd') {
      return [...mtds.map((mtd) => `MTD ${mtd.index} ${mtd.size} ${mtd.erase} ${mtd.write} ${mtd.oob} ${flags(mtd.index)} ${mtd.name}`), 'OK']
    }
    if (name === 'nand') {
      const [, mtd, offset, length] = words.map(Number) as [number, number, number, number]
      const part = backup.manifest.parts.find((entry) => entry.mtd === mtd && offset >= entry.offset && offset + length <= entry.offset + entry.length)
      if (!part) return ['ERR E_ARGS mtd']
      const scale = part.bytes / part.length
      const from = (offset - part.offset) * scale
      const whole = backup.pieces.get(partPath(part)) as Bytes
      const data = length === part.length ? whole : whole.subarray(from, from + length * scale)
      const read = echo.reading(command, data, part.ecc.filter((at) => at >= offset && at < offset + length))
      chunk = read.data
      return [...read.ecc.map((at) => `ECC 0x${at.toString(16).padStart(8, '0')}`), `OK ${chunk.length} ${sha(chunk)}`]
    }
    if (name === 'rm') {
      const path = `${FILES}${words[1]}`
      for (const held of files.keys()) if (held === path || held.startsWith(`${path}/`)) files.delete(held)
    }
    if (name === 'stat') {
      const held = files.get(`${FILES}${words[1]}`)?.slice(0, words[2] === undefined ? undefined : Number(words[2]))
      return [held ? `OK ${held.length} ${sha(held)}` : 'ERR E_NOFILE']
    }
    if (name === 'put') return ['READY']
    if (name === 'get') {
      const [, file, offset, length] = words
      const data = (file === 'log' ? echo.log : (files.get(`${FILES}${file}`) ?? chunk)).subarray(Number(offset), Number(offset) + Number(length))
      return [`DATA ${data.length} ${sha(data)}`, ...(base64(data).match(/.{1,4096}/g) ?? []).map((line) => `:${line}`), 'OK']
    }
    return ['OK']
  }

  const received = (line: string): void => {
    if (!receiving) return
    if (line !== '.') {
      receiving.body += line.slice(1)
      return
    }
    const { path, mark, offset, body } = receiving
    receiving = null
    const data = unbase64(body)
    files.set(path, concat((files.get(path) ?? new Uint8Array(0)).subarray(0, offset), data))
    queueMicrotask(() => say(`OD1 ${mark} OK ${offset + data.length}`))
  }

  const port: Port = {
    send: async (data, ready) => {
      ready?.()
      for (const line of new TextDecoder().decode(data).split('\n')) {
        if (line === '.' || line.startsWith(':')) received(line)
        const sync = /echo OD1B''([0-9a-f]+)$/.exec(line)
        if (sync) queueMicrotask(() => say(`OD1B${sync[1]}`))
        const found = /od1\.sh ([0-9a-f]+) [0-9a-f]{8} (.*)$/.exec(line)
        if (!found) continue
        const [, mark = '', rest = ''] = found
        const words = rest.split(' ')
        const name = words[0] as string
        if (name === 'put') receiving = { path: `${FILES}${words[1]}`, mark, offset: Number(words[2]), body: '' }
        const path = name === 'nand' ? partPath({ mtd: Number(words[1]), index: Number(words[2]) / rules.limits.nandChunk }) : ''
        const command: Command = { name, words, path }
        asked.push(command)
        queueMicrotask(async () => {
          await echo.before(command)
          if (dead) return
          say(echo.answer(command, answers(command)).map((text) => (text.startsWith(':') ? text.slice(1) : `OD1 ${mark} ${text}`)).join('\r\n'))
        })
      }
    },
    onData: (next) => {
      listener = next
    },
    onLost: (next) => {
      lost = next
    },
    close: async () => {},
  }

  const echo: SoftEcho = {
    od: new Od1(port, { idle: 30000 }),
    port,
    mtds,
    asked,
    count: (name, path) => asked.filter((command) => command.name === name && (path === undefined || command.path === path)).length,
    before: () => {},
    answer: (_, lines) => lines,
    reading: (_, data, ecc) => ({ data, ecc }),
    log: new Uint8Array(0),
    files,
    unplug: () => {
      dead = true
      lost()
    },
  }
  return echo
}

export const releaseFiles = (signature: Signature = signedRelease()) => async (role: string): Promise<Source> =>
  bytesSource(signature.files.get(role) as Bytes)

export const smallBackup = (seed = 5000, boot = BOOT): Backup => {
  const backup = backupOf(table(), seed)
  for (const part of backup.manifest.parts) part.boot = boot
  return backup
}

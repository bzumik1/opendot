import { concat, equal, sha, unbase64, base64, utf8, type Bytes } from '../src/core/bytes'
import { framed, LOADER_BUILD, unframed, type LoaderState, type Nand } from '../src/core/ol1'
import type { Port } from '../src/core/od1'

export interface LoaderModel {
  boot: string
  product: string
  build: string
  level: string
  max: number
  line: number
  state: LoaderState
  nand: Nand
  image: Bytes | null
  trial: string | null
  dryRun: () => string | null
  before: (command: string, words: string[]) => unknown
  reply: (line: string) => string | null
  asked: string[]
  started: Bytes | null
  onStart: (image: Bytes) => void
}

export const GOOD_TRIAL = 'slot=b,act=BOOT,rec=2,fit=ok,fc=0'

const number = (word = ''): number => (/^(0|[1-9]\d{0,15})$/.test(word) ? Number(word) : -1)

export const loaderModel = (change: Partial<LoaderModel> = {}): LoaderModel => ({
  boot: '0123456789abcdef0123456789abcdef',
  product: 'cannoli',
  build: `${LOADER_BUILD}-0`,
  level: '3',
  max: 16777216,
  line: 4096,
  state: 'empty',
  nand: 'untouched',
  image: null,
  trial: null,
  dryRun: () => GOOD_TRIAL,
  before: () => {},
  reply: (line) => line,
  asked: [],
  started: null,
  onStart: () => {},
  ...change,
})

export interface LoaderPort extends Port {
  unplug(): void
}

export const loaderPort = (model: LoaderModel): LoaderPort => {
  let listener: (data: Uint8Array) => void = () => {}
  let lost = (): void => {}
  let gone = false
  let session: string | null = null
  let last: { id: number; line: string; answer: string } | null = null
  let parts: Uint8Array[] = []
  let size = 0
  let wanted = ''
  let next = 0
  let pending: number[] = []
  let work: Promise<void> = Promise.resolve()

  const unplug = (): void => {
    if (gone) return
    gone = true
    lost()
  }

  const say = (line: string): void => {
    const sent = model.reply(line)
    if (sent !== null && !gone) listener(utf8(sent))
  }

  const hello = (): string => {
    const state = model.state === 'ready' ? `ready:${sha(model.image as Bytes)}` : model.state
    return `OK boot=${model.boot} product=${model.product} build=${model.build} el=${model.level} max=${model.max} line=${model.line} state=${state} nand=${model.nand} dryrun=${model.trial ?? '-'}`
  }

  const data = (offsetWord: string, text: string): string => {
    if (model.state !== 'loading') return 'ERR STATE'
    if (number(offsetWord) !== next) return `ERR OFFSET ${next}`
    let piece: Bytes
    try {
      piece = unbase64(text)
    } catch {
      return 'ERR DATA'
    }
    if (base64(piece) !== text) return 'ERR DATA'
    if (piece.length < 1 || piece.length > size - next) return 'ERR SIZE'
    parts.push(piece)
    next += piece.length
    return `OK ${next}`
  }

  const load = (sizeWord: string, hash: string): string => {
    if (model.nand !== 'untouched') return 'ERR POWER'
    const length = number(sizeWord)
    if (!/^[0-9a-f]{64}$/.test(hash)) return 'ERR ARGS'
    if (length < 1 || length > model.max) return 'ERR SIZE'
    Object.assign(model, { state: 'loading', image: null })
    parts = []
    size = length
    wanted = hash
    next = 0
    return 'OK 0'
  }

  const check = (): string => {
    if (model.state !== 'loading' || next !== size) return 'ERR STATE'
    const image = concat(...parts)
    parts = []
    if (sha(image) !== wanted) {
      model.state = 'failed'
      return 'ERR HASH'
    }
    Object.assign(model, { state: 'ready', image })
    return `OK ${wanted}`
  }

  const boot = (hash: string): string => {
    if (model.nand !== 'untouched') return 'ERR POWER'
    if (model.state !== 'ready') return 'ERR STATE'
    if (sha(model.image as Bytes) !== hash) return 'ERR HASH'
    model.state = 'booting'
    return 'OK'
  }

  const dryRun = (): string => {
    if (model.trial === null) {
      model.nand = 'busy'
      model.trial = model.dryRun() ?? 'failed'
      model.nand = 'read'
    }
    return model.trial === 'failed' ? 'ERR POWER' : `OK ${model.trial.replaceAll(',', ' ')}`
  }

  const run = (command: string, words: string[]): string => {
    if (command === 'HELLO' && words.length === 0) return hello()
    if (command === 'LOAD' && words.length === 2) return load(words[0] as string, words[1] as string)
    if (command === 'DATA' && words.length === 2) return data(words[0] as string, words[1] as string)
    if (command === 'CHECK' && words.length === 0) return check()
    if (command === 'BOOT' && words.length === 1) return boot(words[0] as string)
    if (command === 'DRYRUN' && words.length === 0) return dryRun()
    return ['HELLO', 'LOAD', 'DATA', 'CHECK', 'BOOT', 'DRYRUN'].includes(command) ? 'ERR ARGS' : 'ERR COMMAND'
  }

  const answered = (line: string, own: string, id: number, command: string, words: string[]): string => {
    if (command === 'HELLO' && id === 1 && own !== session) {
      session = own
      last = null
      if (model.state === 'loading') model.state = 'empty'
      parts = []
    }
    if (own !== session) return 'ERR SESSION'
    if (last?.id === id && last.line === line) return last.answer
    if (id !== (last?.id ?? 0) + 1) return 'ERR ID'
    const answer = run(command, words)
    last = { id, line, answer }
    return answer
  }

  const take = async (line: string): Promise<void> => {
    const body = unframed(line)
    if (body === null) return
    const [head, own = '', idWord, command = '', ...words] = body.split(' ')
    const id = number(idWord)
    if (head !== 'ol1' || !/^[0-9a-f]{16}$/.test(own) || id < 1) return
    model.asked.push([command, ...words.slice(0, command === 'DATA' ? 1 : 2)].join(' '))
    await model.before(command, words)
    if (gone) return
    const answer = answered(line, own, id, command, words)
    say(framed(`OL1 ${own} ${id} ${answer}`))
    if (model.state === 'booting' && model.image && !model.started) {
      model.started = model.image
      queueMicrotask(() => {
        unplug()
        model.onStart(model.started as Bytes)
      })
    }
  }

  return {
    send: async (bytes, ready) => {
      ready?.()
      if (gone) return
      for (const byte of bytes) {
        if (byte !== 0x0a) {
          pending.push(byte)
          continue
        }
        const line = pending
        pending = []
        if (line.length >= model.line || line.some((one) => one < 0x20 || one > 0x7e)) continue
        const text = String.fromCharCode(...line)
        work = work.then(() => take(text))
      }
    },
    onData: (next) => {
      listener = next
    },
    onLost: (next) => {
      lost = next
      if (gone) next()
    },
    close: async () => {},
    unplug,
  }
}

export const sameImage = (model: LoaderModel, image: Uint8Array): boolean => model.started !== null && equal(model.started, image)

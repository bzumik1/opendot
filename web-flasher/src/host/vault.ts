import type { Expected } from '../core/archive'
import type { Bytes } from '../core/bytes'
import type { Vault } from '../core/capture'
import type { Manifest } from '../core/journal'
import type { Release } from '../core/release'
import { Stop } from '../core/stop'
import type { Request } from './vault.worker'
import script from './vault.worker?worker&url'

export interface Channel {
  postMessage(message: unknown, transfer: Transferable[]): void
  onmessage: ((event: { data: unknown }) => void) | null
  onerror: ((event: unknown) => void) | null
  terminate(): void
}

export type Progress = (done: number, total: number) => void

export interface Summary {
  size: number
  sha256: string
}

export interface Verdict extends Summary {
  manifest: Manifest
  release: Release
}

export interface PrivateVault extends Vault {
  file(): Promise<File>
  check(expected: Expected | null, progress?: Progress): Promise<Verdict>
  digest(file: Blob, progress?: Progress): Promise<Summary>
  remove(): Promise<void>
  drop(): void
}

interface Policies {
  createPolicy(name: string, rules: { createScriptURL: () => string }): { createScriptURL(value: string): unknown }
}

interface Waiting {
  resolve: (value: never) => void
  reject: (error: Stop) => void
  progress?: Progress
}

interface Reply {
  id: number
  value?: unknown
  code?: string
  message?: string
  done?: number
  total?: number
}

let policy: ReturnType<Policies['createPolicy']> | undefined
let asked = false

export const startWorker = (): Channel => {
  const policies = (globalThis as { trustedTypes?: Policies }).trustedTypes
  policy ??= policies?.createPolicy('opendot-vault', { createScriptURL: () => script })
  const address = (policy?.createScriptURL(script) ?? script) as string
  return new Worker(address, { type: 'module' }) as unknown as Channel
}

const persist = (): void => {
  if (asked) return
  asked = true
  void globalThis.navigator?.storage?.persist?.().catch(() => {})
}

export const freeSpace = async (): Promise<number | null> => {
  try {
    const { quota, usage } = await navigator.storage.estimate()
    return quota === undefined ? null : quota - (usage ?? 0)
  } catch {
    return null
  }
}

export const openVault = (start: () => Channel = startWorker): PrivateVault => {
  persist()
  const channel = start()
  const waiting = new Map<number, Waiting>()
  let last = 0
  let gone: Stop | null = null
  let epoch = 0

  const end = (why: string): void => {
    epoch++
    gone ??= new Stop('E_DISK', why)
    channel.terminate()
    for (const { reject } of waiting.values()) reject(gone)
    waiting.clear()
  }

  channel.onmessage = ({ data }) => {
    const reply = data as Reply
    const request = waiting.get(reply.id)
    if (!request) return
    if (reply.total !== undefined) return request.progress?.(reply.done as number, reply.total)
    waiting.delete(reply.id)
    if (reply.code === undefined) return request.resolve(reply.value as never)
    if (reply.code !== 'E_FILE') epoch++
    request.reject(new Stop(reply.code, reply.message as string))
  }
  channel.onerror = () => end('The part of the page that holds the backup stopped.')

  const ask = <T>(request: Request, transfer: Transferable[] = [], progress?: Progress): Promise<T> =>
    new Promise<T>((resolve, reject) => {
      if (gone) return reject(gone)
      const id = ++last
      waiting.set(id, { resolve, reject, progress })
      channel.postMessage({ id, ...request }, transfer)
    })

  const hand = (data: Bytes, request: (copy: Bytes) => Request): Promise<void> => {
    const copy = data.slice()
    return ask(request(copy), [copy.buffer])
  }

  return {
    open: () => ask({ op: 'open' }),
    read: (offset, length) => ask({ op: 'read', offset, length }),
    write: (offset, data) => hand(data, (copy) => ({ op: 'write', offset, data: copy })),
    flush: () => ask({ op: 'flush' }),
    journal: () => ask({ op: 'journal' }),
    former: (longerThan) => ask({ op: 'former', longerThan }),
    append: (line) => hand(line, (data) => ({ op: 'append', data })),
    resize: (name, length) => ask({ op: 'resize', name, length }),
    close: () => ask({ op: 'close' }),
    size: () => ask({ op: 'size' }),
    file: () => ask({ op: 'file' }),
    check: (expected, progress) => ask({ op: 'check', expected }, [], progress),
    digest: (file, progress) => ask({ op: 'digest', file }, [], progress),
    remove: () => {
      epoch++
      return ask({ op: 'delete' })
    },
    drop: () => end('The storage of the browser was closed.'),
    epoch: () => epoch,
  }
}

import type { Bytes } from '../src/core/bytes'
import type { Channel } from '../src/host/vault'
import { serve, type Handle, type Keeper, type Port, type Shelf } from '../src/host/vault.worker'

export interface Operation {
  kind: 'open' | 'read' | 'write' | 'truncate' | 'getSize' | 'flush' | 'close' | 'find' | 'file' | 'remove'
  name: string
  at?: number
  length?: number
}

export interface View extends Shelf {
  release(): void
}

export interface FakeShelf {
  files: Map<string, { data: Bytes }>
  locked: Set<string>
  log: Operation[]
  fail: (operation: Operation, index: number) => string | null
  view(): View
  bytes(name: string): Bytes
}

const SHORT = 'short'

export const fakeShelf = (): FakeShelf => {
  const files = new Map<string, { data: Bytes }>()
  const locked = new Set<string>()
  const log: Operation[] = []

  const run = (operation: Operation): boolean => {
    const fault = shelf.fail(operation, log.length)
    log.push(operation)
    if (fault === SHORT) return true
    if (fault) throw new DOMException('injected', fault)
    return false
  }

  const resized = (data: Bytes, size: number): Bytes => {
    if (size <= data.length) return data.slice(0, size)
    const out = new Uint8Array(size)
    out.set(data)
    return out
  }

  const view = (): View => {
    const open = new Set<{ name: string; alive: boolean }>()

    const handle = (name: string, cell: { data: Bytes }): Handle => {
      const state = { name, alive: true }
      open.add(state)
      const check = (): void => {
        if (!state.alive) throw new DOMException('closed', 'InvalidStateError')
      }
      return {
        read: (buffer, { at }) => {
          check()
          run({ kind: 'read', name, at, length: buffer.length })
          const part = cell.data.subarray(at, at + buffer.length)
          buffer.set(part)
          return part.length
        },
        write: (buffer, { at }) => {
          check()
          const short = run({ kind: 'write', name, at, length: buffer.length })
          const length = short ? Math.max(0, buffer.length - 1) : buffer.length
          if (at + length > cell.data.length) cell.data = resized(cell.data, at + length)
          cell.data.set(buffer.subarray(0, length), at)
          return length
        },
        truncate: (size) => {
          check()
          run({ kind: 'truncate', name, length: size })
          cell.data = resized(cell.data, size)
        },
        getSize: () => {
          check()
          run({ kind: 'getSize', name })
          return cell.data.length
        },
        flush: () => {
          check()
          run({ kind: 'flush', name })
        },
        close: () => {
          check()
          run({ kind: 'close', name })
          state.alive = false
          open.delete(state)
          locked.delete(name)
        },
      }
    }

    return {
      open: async (name) => {
        run({ kind: 'open', name })
        if (locked.has(name)) throw new DOMException('held', 'NoModificationAllowedError')
        const cell = files.get(name) ?? { data: new Uint8Array(0) }
        files.set(name, cell)
        locked.add(name)
        return handle(name, cell)
      },
      find: async (name) => {
        run({ kind: 'find', name })
        if (!files.has(name)) throw new DOMException('gone', 'NotFoundError')
      },
      file: async (name) => {
        run({ kind: 'file', name })
        const cell = files.get(name)
        if (!cell) throw new DOMException('gone', 'NotFoundError')
        return new Blob([cell.data.slice()])
      },
      remove: async (name) => {
        run({ kind: 'remove', name })
        if (locked.has(name)) throw new DOMException('held', 'NoModificationAllowedError')
        files.delete(name)
      },
      release: () => {
        for (const state of open) {
          state.alive = false
          locked.delete(state.name)
        }
        open.clear()
      },
    }
  }

  const shelf: FakeShelf = {
    files,
    locked,
    log,
    fail: () => null,
    view,
    bytes: (name) => files.get(name)?.data ?? new Uint8Array(0),
  }
  return shelf
}

export const channelTo = (keep: Keeper, onTerminate: () => void = () => {}): Channel => {
  const { port1, port2 } = new MessageChannel()
  serve(port2 as unknown as Port, keep)
  const channel: Channel = {
    postMessage: (message, transfer) => port1.postMessage(message, transfer),
    onmessage: null,
    onerror: null,
    terminate: () => {
      onTerminate()
      port1.close()
      port2.close()
    },
  }
  port1.onmessage = (event) => channel.onmessage?.(event)
  return channel
}

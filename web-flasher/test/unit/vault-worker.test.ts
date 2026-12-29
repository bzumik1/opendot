import { afterEach, describe, expect, test, vi } from 'vitest'
import { sha, utf8 } from '../../src/core/bytes'
import { JOURNAL_LIMIT, keeper, privateShelf, serve, type Keeper, type Port, type Request } from '../../src/host/vault.worker'
import { rules, writeArchive } from '../../testkit/archive'
import type { Plan } from '../../src/core/plan'
import { fakeShelf, type FakeShelf, type Operation } from '../../testkit/vault-shelf'

const quiet = (): void => {}

const made = (shelf: FakeShelf = fakeShelf()) => {
  const view = shelf.view()
  const keep = keeper(view, rules)
  const ask = <T = unknown>(request: Request): Promise<T> => keep(request, quiet) as Promise<T>
  return { shelf, view, keep, ask }
}

const opened = async (shelf?: FakeShelf) => {
  const vault = made(shelf)
  await vault.ask({ op: 'open' })
  return vault
}

const failing = (kind: Operation['kind'], name: string, fault: string) => (operation: Operation) =>
  operation.kind === kind && operation.name === name ? fault : null

const disk = (message: RegExp) => ({ code: 'E_DISK', message: expect.stringMatching(message) })

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('the worker that holds the two files', () => {
  test('writes and reads at a place, appends to the journal and sets lengths', async () => {
    const { ask, shelf } = await opened()
    await ask({ op: 'write', offset: 4, data: utf8('abcd') })
    await ask({ op: 'write', offset: 0, data: utf8('wxyz') })
    expect(await ask({ op: 'read', offset: 2, length: 4 })).toEqual(utf8('yzab'))
    expect(await ask({ op: 'read', offset: 6, length: 100 })).toEqual(utf8('cd'))
    await ask({ op: 'append', data: utf8('one\n') })
    await ask({ op: 'append', data: utf8('two\n') })
    expect(await ask({ op: 'journal' })).toEqual(utf8('one\ntwo\n'))
    await ask({ op: 'resize', name: 'journal', length: 4 })
    expect(await ask({ op: 'journal' })).toEqual(utf8('one\n'))
    expect(await ask({ op: 'size' })).toBe(8)
    await ask({ op: 'resize', name: 'backup', length: 2 })
    expect(await ask({ op: 'size' })).toBe(2)
    expect(shelf.bytes('backup.tar')).toEqual(utf8('wx'))
  })

  test('flushes after every change of the journal and after every new length', async () => {
    const { ask, shelf } = await opened()
    const from = shelf.log.length
    await ask({ op: 'append', data: utf8('a\n') })
    await ask({ op: 'resize', name: 'backup', length: 3 })
    await ask({ op: 'flush' })
    expect(shelf.log.slice(from).map((operation) => `${operation.kind} ${operation.name}`)).toEqual([
      'find journal', 'getSize journal', 'write journal', 'flush journal', 'find backup.tar', 'truncate backup.tar', 'flush backup.tar', 'flush backup.tar',
    ])
  })

  test('opens once, gives the files back on close and can open them again', async () => {
    const { ask, shelf } = await opened()
    await ask({ op: 'open' })
    await ask({ op: 'write', offset: 0, data: utf8('kept') })
    expect([...shelf.locked].sort()).toEqual(['backup.tar', 'journal'])
    await ask({ op: 'close' })
    await ask({ op: 'close' })
    expect(shelf.locked.size).toBe(0)
    expect(await ask({ op: 'size' })).toBe(4)
    expect(await (await ask<Blob>({ op: 'file' })).text()).toBe('kept')
    await ask({ op: 'open' })
    expect(await ask({ op: 'read', offset: 0, length: 4 })).toEqual(utf8('kept'))
  })

  test('deletes both files, open or not, also when they are already gone', async () => {
    const { ask, shelf } = await opened()
    await ask({ op: 'delete' })
    expect(shelf.files.size).toBe(0)
    expect(shelf.locked.size).toBe(0)
    await ask({ op: 'delete' })
    await ask({ op: 'open' })
    expect([...shelf.files.keys()]).toEqual(['backup.tar', 'journal'])
  })

  test('checks the closed file and gives its size, hash and list', async () => {
    const shelf = fakeShelf()
    const { file, expected } = writeArchive()
    shelf.files.set('backup.tar', { data: file.slice() })
    const { keep } = made(shelf)
    const seen: [number, number][] = []
    const verdict = await keep({ op: 'check', expected }, (done, total) => seen.push([done, total]))
    expect(verdict).toMatchObject({ size: file.length, sha256: sha(file), manifest: expected.manifest, release: { name: '0.0-test' } })
    expect(seen.at(-1)).toEqual([file.length, file.length])
  })

  test('passes on why the check refused the file', async () => {
    const shelf = fakeShelf()
    const { file, expected } = writeArchive()
    const data = file.slice()
    data[512] = (data[512] as number) ^ 1
    shelf.files.set('backup.tar', { data })
    const { ask } = made(shelf)
    await expect(ask({ op: 'check', expected })).rejects.toMatchObject({ code: 'E_BACKUP', message: expect.stringMatching(/is damaged/) })
    await expect(ask({ op: 'open' })).rejects.toMatchObject(disk(/failed before/))
  })

  test('hands over the access files and the list of a finished file', async () => {
    const shelf = fakeShelf()
    const { file, expected } = writeArchive()
    shelf.files.set('backup.tar', { data: file.slice() })
    expect(await made(shelf).ask({ op: 'former', longerThan: 0 })).toEqual({ manifest: expected.manifest, json: expected.signed.json, unit: expected.unit })
  })

  test('gives nothing for a file that is missing, short or damaged, and goes on', async () => {
    const shelf = fakeShelf()
    const { ask } = made(shelf)
    expect(await ask({ op: 'former', longerThan: 0 })).toBeNull()
    const { file, tail } = writeArchive()
    const data = file.slice()
    data[tail + 512] = (data[tail + 512] as number) ^ 1
    shelf.files.set('backup.tar', { data })
    expect(await ask({ op: 'former', longerThan: 0 })).toBeNull()
    await ask({ op: 'open' })
  })

  test('does not read a file that is not longer than its fixed part', async () => {
    const { file, tail } = writeArchive()
    let reads = 0
    const spy = (size: number) => ({ size, slice: (from: number, to: number) => (reads++, new Blob([file.slice(from, Math.min(to, size))])) }) as unknown as Blob
    const view = fakeShelf().view()
    const ask = (size: number) => keeper({ ...view, file: async () => spy(size) }, rules)({ op: 'former', longerThan: tail }, quiet)
    expect(await ask(tail)).toBeNull()
    expect(reads).toBe(0)
    expect(await ask(file.length)).not.toBeNull()
  })

  test('gives a journal of the limit whole and a larger one as empty', async () => {
    const shelf = fakeShelf()
    const { ask } = await opened(shelf)
    shelf.files.get('journal')!.data = new Uint8Array(0)
    await ask({ op: 'resize', name: 'journal', length: JOURNAL_LIMIT })
    expect(((await ask({ op: 'journal' })) as Uint8Array).length).toBe(JOURNAL_LIMIT)
    await ask({ op: 'append', data: utf8('x') })
    const from = shelf.log.length
    expect(((await ask({ op: 'journal' })) as Uint8Array).length).toBe(0)
    expect(shelf.log.slice(from).filter((operation) => operation.kind === 'read').map((operation) => operation.length)).toEqual([0])
  })

  test('takes the hash of any file, with progress, and a file that cannot be read does not end it', async () => {
    const { keep, ask } = made()
    const data = utf8('a saved file')
    const seen: number[] = []
    expect(await keep({ op: 'digest', file: new Blob([data]) }, (done) => seen.push(done))).toEqual({ size: data.length, sha256: sha(data) })
    expect(seen).toEqual([data.length])
    const gone = { size: 4, slice: () => ({ arrayBuffer: () => Promise.reject(new DOMException('gone', 'NotReadableError')) }) }
    await expect(ask({ op: 'digest', file: gone as unknown as Blob })).rejects.toMatchObject({ code: 'E_FILE' })
    await ask({ op: 'open' })
  })
})

describe('a finished file that the storage does not give', () => {
  const stored = () => {
    const shelf = fakeShelf()
    const made = writeArchive()
    shelf.files.set('backup.tar', { data: made.file.slice() })
    return { shelf, view: shelf.view(), ...made }
  }

  const gone = () => Promise.reject(new DOMException('gone', 'NotReadableError'))

  const counted = (file: Uint8Array, failing: number) => {
    const reads = { count: 0 }
    const blob = {
      size: file.length,
      slice: (from: number, to: number) => ({
        arrayBuffer: () => (++reads.count === failing ? gone() : new Blob([new Uint8Array(file.subarray(from, to))]).arrayBuffer()),
      }),
    } as unknown as Blob
    return { reads, blob }
  }

  test('is a failure of the storage when its look-up fails', async () => {
    const { view } = stored()
    const keep = keeper({ ...view, file: () => Promise.reject(new DOMException('no', 'SecurityError')) }, rules)
    await expect(keep({ op: 'former', longerThan: 0 }, quiet)).rejects.toMatchObject(disk(/SecurityError/))
    await expect(keep({ op: 'open' }, quiet)).rejects.toMatchObject(disk(/failed before/))
  })

  test('is a failure of the storage when any single read of it fails', async () => {
    const { view, file } = stored()
    const whole = counted(file, 0)
    expect(await keeper({ ...view, file: async () => whole.blob }, rules)({ op: 'former', longerThan: 0 }, quiet)).not.toBeNull()
    expect(whole.reads.count).toBeGreaterThan(8)
    for (let failing = 1; failing <= whole.reads.count; failing++) {
      const keep = keeper({ ...view, file: async () => counted(file, failing).blob }, rules)
      await expect(keep({ op: 'former', longerThan: 0 }, quiet)).rejects.toMatchObject(disk(/NotReadableError/))
    }
  })

  test('is not called refused when the check itself breaks', async () => {
    const { view } = stored()
    const keep = keeper(view, { ...rules, limits: undefined } as unknown as Plan)
    await expect(keep({ op: 'former', longerThan: 0 }, quiet)).rejects.toMatchObject(disk(/TypeError/))
  })
})

describe('closing', () => {
  const once = (shelf: FakeShelf, kind: Operation['kind'], name: string, fault = 'InvalidStateError') => {
    let done = false
    shelf.fail = (operation) => {
      if (done || operation.kind !== kind || operation.name !== name) return null
      done = true
      return fault
    }
  }

  test.each<[string, Operation['kind'], string, string[]]>([
    ['the look-up fails', 'find', 'backup.tar', ['backup.tar', 'journal']],
    ['the first file does not close', 'close', 'backup.tar', ['backup.tar']],
    ['the second file does not close', 'close', 'journal', ['journal']],
  ])('keeps what is still open when %s, and a second close closes it', async (_, kind, name, held) => {
    const { ask, shelf } = await opened()
    once(shelf, kind, name)
    await expect(ask({ op: 'close' })).rejects.toMatchObject(disk(/InvalidStateError/))
    expect([...shelf.locked].sort()).toEqual(held)
    await expect(ask({ op: 'close' })).resolves.toBeUndefined()
    expect(shelf.locked.size).toBe(0)
    await ask({ op: 'delete' })
    expect(shelf.files.size).toBe(0)
  })

  test('that failed is tried again by the delete', async () => {
    const { ask, shelf } = await opened()
    once(shelf, 'close', 'backup.tar')
    await expect(ask({ op: 'close' })).rejects.toMatchObject(disk(/InvalidStateError/))
    await ask({ op: 'delete' })
    expect(shelf.files.size).toBe(0)
  })

  test('that fails in the delete deletes nothing, and a second delete does', async () => {
    const { ask, shelf } = await opened()
    once(shelf, 'close', 'journal')
    await expect(ask({ op: 'delete' })).rejects.toMatchObject(disk(/InvalidStateError/))
    expect([...shelf.files.keys()].sort()).toEqual(['backup.tar', 'journal'])
    await ask({ op: 'delete' })
    expect(shelf.locked.size).toBe(0)
    expect(shelf.files.size).toBe(0)
  })

  test('after a failed opening is tried again for the file that stayed open', async () => {
    const shelf = fakeShelf()
    let closes = 0
    shelf.fail = (operation) => {
      if (operation.kind === 'open' && operation.name === 'journal') return 'QuotaExceededError'
      return operation.kind === 'close' && closes++ === 0 ? 'InvalidStateError' : null
    }
    const { ask } = made(shelf)
    await expect(ask({ op: 'open' })).rejects.toMatchObject(disk(/is full/))
    expect([...shelf.locked]).toEqual(['backup.tar'])
    await ask({ op: 'close' })
    expect(shelf.locked.size).toBe(0)
  })

  test('gives up files that were deleted, and does not touch them again', async () => {
    const { ask, shelf } = await opened()
    shelf.files.clear()
    await expect(ask({ op: 'close' })).rejects.toMatchObject(disk(/was deleted/))
    const from = shelf.log.length
    await ask({ op: 'close' })
    expect(shelf.log.length).toBe(from)
  })
})

describe('the worker refuses', () => {
  test.each<[string, Request]>([
    ['reading', { op: 'read', offset: 0, length: 1 }],
    ['writing', { op: 'write', offset: 0, data: utf8('x') }],
    ['appending', { op: 'append', data: utf8('x') }],
    ['the journal', { op: 'journal' }],
    ['a new length', { op: 'resize', name: 'backup', length: 0 }],
    ['flushing', { op: 'flush' }],
  ])('%s while the files are not open', async (_, request) => {
    await expect(made().ask(request)).rejects.toMatchObject(disk(/not open/))
  })

  test.each<[string, Request]>([
    ['the file', { op: 'file' }],
    ['the check', { op: 'check', expected: null }],
  ])('%s while it still holds the file', async (_, request) => {
    await expect((await opened()).ask(request)).rejects.toMatchObject(disk(/still holds/))
  })

  test('a short write, and then everything but close and delete', async () => {
    const { ask, shelf } = await opened()
    shelf.fail = failing('write', 'backup.tar', 'short')
    await expect(ask({ op: 'write', offset: 0, data: utf8('abc') })).rejects.toMatchObject(disk(/is full/))
    shelf.fail = () => null
    for (const request of [
      { op: 'open' }, { op: 'read', offset: 0, length: 1 }, { op: 'write', offset: 0, data: utf8('x') }, { op: 'append', data: utf8('x') },
      { op: 'journal' }, { op: 'resize', name: 'backup', length: 0 }, { op: 'flush' }, { op: 'size' }, { op: 'file' },
      { op: 'check', expected: null }, { op: 'digest', file: new Blob([]) },
    ] as Request[]) {
      await expect(ask(request)).rejects.toMatchObject(disk(/failed before/))
    }
    await ask({ op: 'close' })
    expect(shelf.locked.size).toBe(0)
    await ask({ op: 'delete' })
    expect(shelf.files.size).toBe(0)
  })

  test.each<[string, Request]>([
    ['write', { op: 'write', offset: 0, data: utf8('x') }],
    ['append', { op: 'append', data: utf8('x') }],
    ['resize the file', { op: 'resize', name: 'backup', length: 9 }],
    ['resize the journal', { op: 'resize', name: 'journal', length: 9 }],
    ['close', { op: 'close' }],
  ])('to %s when the files were deleted under it, and does not close them', async (_, request) => {
    const { ask, shelf } = await opened()
    shelf.files.clear()
    const from = shelf.log.length
    await expect(ask(request)).rejects.toMatchObject(disk(/was deleted/))
    expect(shelf.log.slice(from).map((operation) => operation.kind)).toEqual(['find'])
  })

  test('a short write of the journal', async () => {
    const { ask, shelf } = await opened()
    shelf.fail = failing('write', 'journal', 'short')
    await expect(ask({ op: 'append', data: utf8('abc') })).rejects.toMatchObject(disk(/is full/))
  })

  test.each<[string, RegExp]>([
    ['QuotaExceededError', /is full/],
    ['NoModificationAllowedError', /another window or tab/],
    ['NotFoundError', /was deleted/],
    ['InvalidStateError', /failed \(InvalidStateError\)/],
  ])('to go on after %s', async (fault, message) => {
    const { ask, shelf } = await opened()
    shelf.fail = failing('flush', 'backup.tar', fault)
    await expect(ask({ op: 'flush' })).rejects.toMatchObject(disk(message))
    shelf.fail = () => null
    await expect(ask({ op: 'flush' })).rejects.toMatchObject(disk(/failed before/))
  })

  test('files that another tab holds, and keeps none of them', async () => {
    const shelf = fakeShelf()
    const first = await opened(shelf)
    const second = made(shelf)
    await expect(second.ask({ op: 'open' })).rejects.toMatchObject(disk(/another window or tab/))
    await first.ask({ op: 'write', offset: 0, data: utf8('x') })
  })

  test('to hold one file when the other cannot be opened', async () => {
    const shelf = fakeShelf()
    shelf.fail = failing('open', 'journal', 'NoModificationAllowedError')
    await expect(made(shelf).ask({ op: 'open' })).rejects.toMatchObject(disk(/another window or tab/))
    expect(shelf.locked.size).toBe(0)
  })

  test('reports the first cause also when closing the other file fails then', async () => {
    const shelf = fakeShelf()
    shelf.fail = (operation) =>
      operation.kind === 'open' && operation.name === 'journal' ? 'QuotaExceededError' : operation.kind === 'close' ? 'InvalidStateError' : null
    await expect(made(shelf).ask({ op: 'open' })).rejects.toMatchObject(disk(/is full/))
  })

  test('nothing to the delete when a file cannot be closed', async () => {
    const { ask, shelf } = await opened()
    shelf.fail = failing('close', 'backup.tar', 'InvalidStateError')
    await expect(ask({ op: 'close' })).rejects.toMatchObject(disk(/InvalidStateError/))
    expect(shelf.locked.has('journal')).toBe(false)
    await expect(ask({ op: 'delete' })).rejects.toMatchObject(disk(/InvalidStateError/))
    shelf.fail = () => null
    await ask({ op: 'delete' })
    expect(shelf.files.size).toBe(0)
  })

  test('to say that it deleted what it could not delete', async () => {
    const shelf = fakeShelf()
    const first = await opened(shelf)
    await expect(made(shelf).ask({ op: 'delete' })).rejects.toMatchObject(disk(/another window or tab/))
    expect(shelf.files.size).toBe(2)
    await first.ask({ op: 'delete' })
  })
})

describe('the messages of the worker', () => {
  const port = (keep: Keeper) => {
    const sent: { message: unknown; transfer: Transferable[] }[] = []
    const fake: Port = { onmessage: null, postMessage: (message, transfer) => sent.push({ message, transfer }) }
    serve(fake, keep)
    return { sent, send: (data: unknown) => fake.onmessage?.({ data }) }
  }

  test('are answered one after another, in their order', async () => {
    const order: string[] = []
    let release = (): void => {}
    const { send, sent } = port(async (request) => {
      order.push(`start ${request.op}`)
      if (request.op === 'open') await new Promise<void>((resolve) => (release = resolve))
      order.push(`end ${request.op}`)
    })
    send({ id: 1, op: 'open' })
    send({ id: 2, op: 'flush' })
    await vi.waitFor(() => expect(order).toEqual(['start open']))
    release()
    await vi.waitFor(() => expect(sent).toHaveLength(2))
    expect(order).toEqual(['start open', 'end open', 'start flush', 'end flush'])
  })

  test('carry the progress, hand over read bytes and name an error by its code', async () => {
    const data = utf8('abc')
    const { send, sent } = port(async (request, progress) => {
      if (request.op === 'read') return data
      progress(1, 2)
      throw Object.assign(new Error('no'), { code: 'E_DISK' })
    })
    send({ id: 1, op: 'read' })
    send({ id: 2, op: 'flush' })
    await vi.waitFor(() => expect(sent).toHaveLength(3))
    expect(sent).toEqual([
      { message: { id: 1, value: data }, transfer: [data.buffer] },
      { message: { id: 2, done: 1, total: 2 }, transfer: [] },
      { message: { id: 2, code: 'E_DISK', message: 'no' }, transfer: [] },
    ])
  })
})

describe('the private storage of the browser', () => {
  const file = { createSyncAccessHandle: async () => 'handle', getFile: async () => 'file' }

  const stub = (error?: string) => {
    const calls: unknown[] = []
    vi.stubGlobal('navigator', {
      storage: {
        getDirectory: async () => ({
          getFileHandle: async (...args: unknown[]) => (calls.push(args), file),
          removeEntry: async (name: string) => {
            calls.push(['remove', name])
            if (error) throw new DOMException('no', error)
          },
        }),
      },
    })
    return calls
  }

  test('creates a file only when it is opened for writing', async () => {
    const calls = stub()
    expect(await privateShelf.open('backup.tar')).toBe('handle')
    expect(await privateShelf.file('backup.tar')).toBe('file')
    expect(await privateShelf.find('journal')).toBe(file)
    await privateShelf.remove('journal')
    expect(calls).toEqual([['backup.tar', { create: true }], ['backup.tar'], ['journal'], ['remove', 'journal']])
  })

  test('takes a file that is already gone as deleted, and no other failure', async () => {
    stub('NotFoundError')
    await privateShelf.remove('journal')
    stub('NoModificationAllowedError')
    await expect(privateShelf.remove('journal')).rejects.toMatchObject({ name: 'NoModificationAllowedError' })
  })
})

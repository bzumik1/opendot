import { afterEach, describe, expect, test, vi } from 'vitest'
import { utf8 } from '../../src/core/bytes'
import { freeSpace, openVault, startWorker, type Channel } from '../../src/host/vault'
import { keeper } from '../../src/host/vault.worker'
import { rules, writeArchive } from '../../testkit/archive'
import { channelTo, fakeShelf } from '../../testkit/vault-shelf'

interface Sent {
  message: { id: number; op: string; data?: Uint8Array }
  transfer: Transferable[]
}

const manual = () => {
  const sent: Sent[] = []
  let ended = 0
  const channel: Channel = {
    postMessage: (message, transfer) => sent.push({ message: message as Sent['message'], transfer }),
    onmessage: null,
    onerror: null,
    terminate: () => void ended++,
  }
  const vault = openVault(() => channel)
  return { vault, sent, channel, ended: () => ended, reply: (data: object) => channel.onmessage?.({ data }) }
}

const real = () => {
  const shelf = fakeShelf()
  const view = shelf.view()
  return { shelf, vault: openVault(() => channelTo(keeper(view, rules), view.release)) }
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('the page side of the vault', () => {
  test('carries every request to the worker and its answer back', async () => {
    const { vault, shelf } = real()
    await vault.open()
    await vault.write(0, utf8('abcd'))
    await vault.append(utf8('line\n'))
    await vault.flush()
    expect(await vault.read(1, 2)).toEqual(utf8('bc'))
    expect(await vault.journal()).toEqual(utf8('line\n'))
    await vault.resize('backup', 3)
    expect(await vault.former(0)).toBeNull()
    await vault.close()
    expect(await vault.size()).toBe(3)
    expect(await (await vault.file()).text()).toBe('abc')
    expect((await vault.digest(new Blob(['abc']))).size).toBe(3)
    await vault.remove()
    expect(shelf.files.size).toBe(0)
    vault.drop()
  })

  test('brings the progress of a check and the reason of a refusal', async () => {
    const { vault, shelf } = real()
    const { file, expected } = writeArchive()
    shelf.files.set('backup.tar', { data: file.slice() })
    const seen: number[] = []
    expect((await vault.check(expected, (done) => seen.push(done))).size).toBe(file.length)
    expect(seen.at(-1)).toBe(file.length)
    await expect(vault.check({ ...expected, unit: { ...expected.unit, login: utf8('x') } })).rejects.toMatchObject({ name: 'Stop', code: 'E_BACKUP' })
    vault.drop()
  })

  test('hands the worker a copy of the bytes and leaves those of the caller', async () => {
    const { vault, sent } = manual()
    const data = utf8('abc')
    for (const sending of [vault.write(5, data), vault.append(data)]) sending.catch(() => {})
    for (const { message, transfer } of sent) {
      expect(message.data).toEqual(data)
      expect(message.data).not.toBe(data)
      expect(transfer).toEqual([message.data!.buffer])
      expect(message.data!.buffer).not.toBe(data.buffer)
    }
    expect(sent.map(({ message }) => message.op)).toEqual(['write', 'append'])
    expect(sent[0]!.message.id).not.toBe(sent[1]!.message.id)
    vault.drop()
  })

  test('drops what answers after it was closed, and refuses what is asked then', async () => {
    const { vault, sent, reply, ended } = manual()
    const counted: number[] = []
    const asked = vault.check(null, (done) => counted.push(done))
    const read = vault.read(0, 1)
    reply({ id: sent[0]!.message.id, done: 1, total: 4 })
    vault.drop()
    vault.drop()
    expect(ended()).toBeGreaterThan(0)
    reply({ id: sent[0]!.message.id, done: 2, total: 4 })
    reply({ id: sent[0]!.message.id, value: {} })
    reply({ id: sent[1]!.message.id, value: utf8('x') })
    await expect(asked).rejects.toMatchObject({ code: 'E_DISK', message: expect.stringMatching(/was closed/) })
    await expect(read).rejects.toMatchObject({ code: 'E_DISK' })
    expect(counted).toEqual([1])
    await expect(vault.open()).rejects.toMatchObject({ code: 'E_DISK' })
    expect(sent).toHaveLength(2)
  })

  test('answers each request once and takes no notice of a strange answer', async () => {
    const { vault, sent, reply } = manual()
    const counted: number[] = []
    const first = vault.check(null, (done) => counted.push(done))
    const id = sent[0]!.message.id
    reply({ id: id + 100, value: 1 })
    reply({ id, value: 'done' })
    reply({ id, done: 3, total: 4 })
    expect(await first).toBe('done')
    expect(counted).toEqual([])
    const size = vault.size()
    reply({ id: sent[1]!.message.id, code: 'E_DISK', message: 'full' })
    await expect(size).rejects.toMatchObject({ code: 'E_DISK', message: 'full' })
    vault.drop()
  })

  test('ends everything when the worker fails', async () => {
    const { vault, channel, ended } = manual()
    const asked = vault.open()
    channel.onerror?.({})
    await expect(asked).rejects.toMatchObject({ code: 'E_DISK', message: expect.stringMatching(/stopped/) })
    await expect(vault.flush()).rejects.toMatchObject({ message: expect.stringMatching(/stopped/) })
    expect(ended()).toBe(1)
  })
})

describe('the count of what the vault has lost', () => {
  test('changes when the vault is closed, deleted or has failed, and not otherwise', async () => {
    const { vault, sent, reply, channel } = manual()
    const start = vault.epoch()
    const answered = async (asked: Promise<unknown>, data: object) => {
      reply({ id: sent.at(-1)!.message.id, ...data })
      await asked.catch(() => {})
      return vault.epoch()
    }
    expect(await answered(vault.close(), {})).toBe(start)
    expect(await answered(vault.digest(new Blob([])), { code: 'E_FILE', message: 'no' })).toBe(start)
    const failed = await answered(vault.flush(), { code: 'E_DISK', message: 'no' })
    expect(failed).toBeGreaterThan(start)
    const refused = await answered(vault.check(null), { code: 'E_BACKUP', message: 'no' })
    expect(refused).toBeGreaterThan(failed)
    vault.remove().catch(() => {})
    const removed = vault.epoch()
    expect(removed).toBeGreaterThan(refused)
    channel.onerror?.({})
    const stopped = vault.epoch()
    expect(stopped).toBeGreaterThan(removed)
    vault.drop()
    expect(vault.epoch()).toBeGreaterThan(stopped)
  })
})

describe('what the browser says about its storage', () => {
  test.each<[string, object, number | null]>([
    ['the rest of the quota', { estimate: async () => ({ quota: 100, usage: 30 }) }, 70],
    ['the quota when it says nothing of its use', { estimate: async () => ({ quota: 100 }) }, 100],
    ['nothing without a quota', { estimate: async () => ({}) }, null],
    ['nothing when the estimate fails', { estimate: async () => Promise.reject(new Error('no')) }, null],
    ['nothing without an estimate', {}, null],
  ])('is %s', async (_, storage, wanted) => {
    vi.stubGlobal('navigator', { storage })
    expect(await freeSpace()).toBe(wanted)
  })

  test('is asked once to keep the storage, and a refusal is ignored', async () => {
    vi.resetModules()
    let asked = 0
    vi.stubGlobal('navigator', { storage: { persist: async () => (asked++, Promise.reject(new Error('no'))) } })
    const fresh = await import('../../src/host/vault')
    const idle = (): Channel => ({ postMessage: () => {}, onmessage: null, onerror: null, terminate: () => {} })
    fresh.openVault(idle)
    fresh.openVault(idle)
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(asked).toBe(1)
  })

  test.each<[string, object | undefined]>([
    ['no navigator', undefined],
    ['no storage', {}],
    ['no way to ask', { storage: {} }],
  ])('works with %s', async (_, navigator) => {
    vi.resetModules()
    vi.stubGlobal('navigator', navigator)
    const fresh = await import('../../src/host/vault')
    fresh.openVault(() => ({ postMessage: () => {}, onmessage: null, onerror: null, terminate: () => {} }))
  })
})

describe('the start of the worker', () => {
  const worker = () => {
    const started: { address: unknown; options: unknown }[] = []
    vi.stubGlobal('Worker', class {
      constructor(address: unknown, options: unknown) {
        started.push({ address, options })
      }
    })
    return started
  }

  test('gives the plain address where the browser has no trusted types', async () => {
    vi.resetModules()
    const started = worker()
    const fresh = await import('../../src/host/vault')
    fresh.startWorker()
    expect(started).toEqual([{ address: expect.stringMatching(/vault\.worker/), options: { type: 'module' } }])
    expect(startWorker).toBeTypeOf('function')
  })

  test('makes one policy that gives only the address of the worker', async () => {
    vi.resetModules()
    const started = worker()
    const made: string[] = []
    let rules: { createScriptURL: (value: string) => string } | undefined
    vi.stubGlobal('trustedTypes', {
      createPolicy: (name: string, given: typeof rules) => {
        made.push(name)
        rules = given
        return { createScriptURL: (value: string) => ({ trusted: rules!.createScriptURL(value) }) }
      },
    })
    const fresh = await import('../../src/host/vault')
    fresh.startWorker()
    fresh.startWorker()
    expect(made).toEqual(['opendot-vault'])
    expect(rules!.createScriptURL('https://example.invalid/other.js')).toMatch(/vault\.worker/)
    expect(started.map((one) => one.address)).toEqual([{ trusted: expect.stringMatching(/vault\.worker/) }, { trusted: expect.stringMatching(/vault\.worker/) }])
  })
})

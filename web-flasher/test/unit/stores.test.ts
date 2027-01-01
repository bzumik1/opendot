import { afterEach, describe, expect, test, vi } from 'vitest'
import { sha } from '../../src/core/bytes'
import { DownloadStore, FolderStore, MemoryStore, flatName, load, save } from '../../src/core/store'
import { GuardedStore, offerDownload, pickFolder, separateFolders } from '../../src/host/storage'

const bytes = (...values: number[]): Uint8Array => Uint8Array.from(values)
const file = (name: string, data: Uint8Array): File => new File([data as BlobPart], name)

describe('download store', () => {
  const make = () => {
    const offered: [string, Blob][] = []
    return { store: new DownloadStore((name, blob) => offered.push([name, blob])), offered, names: () => offered.map(([name]) => name) }
  }

  test('offers each file once and the journal only when it is sealed', async () => {
    const { store, names } = make()
    await save(store, 'backup/a.bin', bytes(1, 2, 3))
    await save(store, 'backup/a.bin', bytes(1, 2, 3))
    await save(store, 'session.json', bytes(9))
    expect(names()).toEqual([flatName('backup/a.bin')])
    expect(flatName('backup/a.bin')).toBe('opendot--backup--a.bin')
    expect(store.unconfirmed()).toEqual(['backup/a.bin'])
    expect(store.seal()).toBe(false)
    expect(names()).toContain('opendot--session-0001.json')
    expect(store.unconfirmed()).toContain('session.json')
    expect([...(await load(store, 'backup/a.bin'))]).toEqual([1, 2, 3])
  })

  test('the seal holds only for the journal that was chosen again', async () => {
    const { store, offered, names } = make()
    await save(store, 'session.json', bytes(1))
    expect(store.seal()).toBe(false)
    expect(store.seal()).toBe(false)
    expect(names()).toEqual(['opendot--session-0001.json', 'opendot--session-0002.json'])
    expect(await store.confirm([new File([(offered[1] as [string, Blob])[1]], 'opendot--session-0002.json')])).toEqual({ accepted: 1, refused: [] })
    expect(store.seal()).toBe(true)
    await save(store, 'session.json', bytes(2))
    expect(store.seal()).toBe(false)
    expect(names().at(-1)).toBe('opendot--session-0003.json')
    expect(await store.confirm([file('opendot--session-0002.json', bytes(1))])).toEqual({ accepted: 0, refused: ['session.json'] })
    expect(store.seal()).toBe(false)
  })

  test('files stay unconfirmed until they are chosen again and match', async () => {
    const { store } = make()
    await save(store, 'backup/a.bin', bytes(1, 2, 3))
    await save(store, 'backup/b.bin', bytes(4))
    expect(store.unconfirmed().sort()).toEqual(['backup/a.bin', 'backup/b.bin'])
    const result = await store.confirm([file('opendot--backup--a.bin', bytes(1, 2, 3)), file('unrelated.txt', bytes(1))])
    expect(result).toEqual({ accepted: 1, refused: [] })
    expect(store.unconfirmed()).toEqual(['backup/b.bin'])
  })

  test('files that never arrived are offered again, confirmed ones are not', async () => {
    const { store, offered, names } = make()
    await save(store, 'backup/a.bin', bytes(1))
    await save(store, 'backup/b.bin', bytes(2))
    await save(store, 'session.json', bytes(3))
    store.seal()
    await store.confirm([file('opendot--backup--a.bin', bytes(1))])
    offered.length = 0
    store.offerAgain()
    expect(names()).toEqual(['opendot--backup--b.bin', 'opendot--session-0002.json'])
  })

  test('a changed file is refused and stays unconfirmed', async () => {
    const { store } = make()
    await save(store, 'backup/a.bin', bytes(1, 2, 3))
    const result = await store.confirm([file('opendot--backup--a.bin', bytes(1, 2, 4))])
    expect(result).toEqual({ accepted: 0, refused: ['backup/a.bin'] })
    expect(store.unconfirmed()).toEqual(['backup/a.bin'])
    expect([...(await load(store, 'backup/a.bin'))]).toEqual([1, 2, 3])
  })

  describe('backup part verification', () => {
    const path = 'backup/mtd7/0001'
    const name = flatName(path)
    const limit = 5 * 1024 * 1024

    afterEach(() => {
      vi.restoreAllMocks()
      vi.unstubAllGlobals()
    })

    test('checks the entire part with Web Crypto through the size limit', async () => {
      const { store } = make()
      const digest = vi.spyOn(crypto.subtle, 'digest')
      const data = new Uint8Array(limit)
      data[limit - 1] = 1
      const wanted = new Map([[path, sha(data)]])
      expect(await store.confirm([file(name, data)], wanted)).toEqual({ accepted: 1, refused: [] })
      expect(digest).toHaveBeenCalledTimes(1)
      expect(digest).toHaveBeenCalledWith('SHA-256', expect.objectContaining({ byteLength: limit }))
    })

    test('refuses an altered part without replacing the pending download', async () => {
      const { store } = make()
      await save(store, path, bytes(1, 2))
      const digest = vi.spyOn(crypto.subtle, 'digest')
      expect(await store.confirm([file(name, bytes(1, 3))])).toEqual({ accepted: 0, refused: [path] })
      expect(digest).toHaveBeenCalledTimes(1)
      expect(store.unconfirmed()).toEqual([path])
      expect(await load(store, path)).toEqual(bytes(1, 2))
    })

    test('streams larger parts and unrelated files', async () => {
      const { store } = make()
      const digest = vi.spyOn(crypto.subtle, 'digest')
      const large = file(name, new Uint8Array(limit + 1))
      const slice = vi.spyOn(large, 'slice')
      const other = file(flatName('backup/mtd7/info'), bytes(1))
      expect(await store.confirm([large, other])).toEqual({ accepted: 2, refused: [] })
      expect(slice).toHaveBeenCalledTimes(2)
      expect(digest).not.toHaveBeenCalled()
    })

    test('still checks the digest without SubtleCrypto', async () => {
      const { store } = make()
      await save(store, path, bytes(1))
      vi.stubGlobal('crypto', {})
      expect(await store.confirm([file(name, bytes(2))])).toEqual({ accepted: 0, refused: [path] })
      expect(await store.confirm([file(name, bytes(1))])).toEqual({ accepted: 1, refused: [] })
    })

    test('checks the same bytes without rereading if Web Crypto rejects', async () => {
      const { store } = make()
      await save(store, path, bytes(1))
      const part = file(name, bytes(2))
      const slice = vi.spyOn(part, 'slice')
      const digest = vi.spyOn(crypto.subtle, 'digest').mockRejectedValue(new Error('unavailable'))
      expect(await store.confirm([part])).toEqual({ accepted: 0, refused: [path] })
      expect(await store.confirm([file(name, bytes(1))])).toEqual({ accepted: 1, refused: [] })
      expect(digest).toHaveBeenCalledTimes(2)
      expect(slice).toHaveBeenCalledTimes(1)
    })

    test('propagates a failed read without retrying it', async () => {
      const { store } = make()
      const part = file(name, bytes(1))
      const failure = new DOMException('unreadable', 'NotReadableError')
      vi.spyOn(part, 'slice').mockImplementationOnce(() => { throw failure })
      await expect(store.confirm([part])).rejects.toBe(failure)
      expect(await store.open(path)).toBeNull()
    })
  })

  test('the copy that a browser renamed is found by its content', async () => {
    const { store } = make()
    await save(store, 'backup/mtd7/0001', bytes(5, 5))
    const result = await store.confirm([file('opendot--backup--mtd7--0001', bytes(4, 4)), file('opendot--backup--mtd7--0001 (1)', bytes(5, 5))])
    expect(result).toEqual({ accepted: 1, refused: [] })
    expect(store.unconfirmed()).toEqual([])
  })

  test('from an earlier session the session file with the highest number is taken', async () => {
    const { store, names } = make()
    const result = await store.confirm([
      file('opendot--session-0002.json', bytes(2)), file('opendot--session-0010.json', bytes(10)), file('opendot--session-0009(1).json', bytes(9)),
    ])
    expect(result).toEqual({ accepted: 1, refused: [] })
    expect([...(await load(store, 'session.json'))]).toEqual([10])
    await save(store, 'session.json', bytes(11))
    store.seal()
    expect(names()).toEqual(['opendot--session-0011.json'])
  })

  test('a file that the journal does not know is refused', async () => {
    const { store } = make()
    const wanted = new Map([['old/boot_a', 'ab'.repeat(32)]])
    expect(await store.confirm([file('opendot--old--boot_a', bytes(1))], wanted)).toEqual({ accepted: 0, refused: ['old/boot_a'] })
    expect(await store.open('old/boot_a')).toBeNull()
  })
})

describe('guarded store', () => {
  const failing = (name: string): MemoryStore => {
    const inner = new MemoryStore()
    inner.create = async () => ({
      write: async () => Promise.reject(new DOMException('x', name)),
      close: async () => {},
    })
    return inner
  }

  test('maps browser file errors to the disk error', async () => {
    for (const name of ['NotAllowedError', 'QuotaExceededError', 'NoModificationAllowedError']) {
      const writer = await new GuardedStore(failing(name)).create('x')
      await expect(writer.write(bytes(1))).rejects.toMatchObject({ code: 'E_DISK' })
    }
    const writer = await new GuardedStore(failing('QuotaExceededError')).create('x')
    await expect(writer.write(bytes(1))).rejects.toMatchObject({ message: expect.stringContaining('disk is full') })
  })

  test('leaves other errors and good data alone', async () => {
    const inner = new MemoryStore()
    inner.create = async () => ({ write: async () => Promise.reject(new TypeError('x')), close: async () => {} })
    await expect((await new GuardedStore(inner).create('x')).write(bytes(1))).rejects.toBeInstanceOf(TypeError)
    const good = new GuardedStore(new MemoryStore())
    await save(good, 'a', bytes(1, 2))
    expect([...(await load(good, 'a'))]).toEqual([1, 2])
    expect(await good.open('none')).toBeNull()
  })
})

class FakeFile {
  data: Uint8Array = new Uint8Array(0)
}
const dirOf = (name: string, tree: Map<string, unknown> = new Map()) => {
  const handle = {
    name,
    getDirectoryHandle: async (child: string, options?: { create?: boolean }) => {
      let found = tree.get(child) as ReturnType<typeof dirOf> | undefined
      if (!found) {
        if (!options?.create) throw new DOMException('x', 'NotFoundError')
        found = dirOf(child)
        tree.set(child, found)
      }
      return found
    },
    getFileHandle: async (child: string, options?: { create?: boolean }) => {
      let found = tree.get(child) as FakeFile | undefined
      if (!found) {
        if (!options?.create) throw new DOMException('x', 'NotFoundError')
        found = new FakeFile()
        tree.set(child, found)
      }
      const entry = found
      return {
        getFile: async () => new File([entry.data as BlobPart], child),
        createWritable: async () => {
          const parts: Uint8Array[] = []
          return {
            write: async (data: Uint8Array) => void parts.push(new Uint8Array(data)),
            close: async () => {
              entry.data = Uint8Array.from(parts.flatMap((part) => [...part]))
            },
          }
        },
      }
    },
    removeEntry: async (child: string) => {
      if (!tree.delete(child)) throw new DOMException('x', 'NotFoundError')
    },
  }
  return handle
}

describe('folder store', () => {
  test('writes into nested folders, reads back and removes', async () => {
    const store = new FolderStore(dirOf('session') as unknown as FileSystemDirectoryHandle)
    expect(store.label).toBe('session')
    await save(store, 'backup/a/b.bin', bytes(1, 2))
    expect([...(await load(store, 'backup/a/b.bin'))]).toEqual([1, 2])
    expect(await store.open('missing/x')).toBeNull()
    await store.remove('backup/a/b.bin')
    await store.remove('backup/a/b.bin')
    expect(await store.open('backup/a/b.bin')).toBeNull()
  })
})

describe('folder choice', () => {
  const handle = (over: Record<string, unknown> = {}) => ({ name: 'f', queryPermission: async () => 'granted', isSameEntry: async () => false, resolve: async () => null, ...over }) as unknown as FileSystemDirectoryHandle

  test('asks for read and write access and the remembered id', async () => {
    const picker = vi.fn(async () => handle())
    await pickFolder({ showDirectoryPicker: picker }, 'opendot')
    expect(picker).toHaveBeenCalledWith({ id: 'opendot', mode: 'readwrite' })
  })

  test('asks again when permission is a prompt, and refuses a denial', async () => {
    const request = vi.fn(async () => 'granted')
    await pickFolder({ showDirectoryPicker: async () => handle({ queryPermission: async () => 'prompt', requestPermission: request }) }, 'x')
    expect(request).toHaveBeenCalled()
    await expect(pickFolder({ showDirectoryPicker: async () => handle({ queryPermission: async () => 'denied' }) }, 'x')).rejects.toMatchObject({ code: 'E_DISK' })
  })

  test('a cancelled picker and a missing picker give plain errors', async () => {
    await expect(pickFolder({ showDirectoryPicker: async () => Promise.reject(new DOMException('x', 'AbortError')) }, 'x')).rejects.toMatchObject({ code: 'E_CANCEL' })
    await expect(pickFolder({}, 'x')).rejects.toMatchObject({ code: 'E_DISK' })
  })

  test('the second copy must be elsewhere', async () => {
    await expect(separateFolders(handle(), handle())).resolves.toBeUndefined()
    await expect(separateFolders(handle({ isSameEntry: async () => true }), handle())).rejects.toMatchObject({ code: 'E_COPY' })
    await expect(separateFolders(handle({ resolve: async () => ['a'] }), handle())).rejects.toMatchObject({ code: 'E_COPY' })
    await expect(separateFolders(handle(), handle({ resolve: async () => [] }))).rejects.toMatchObject({ code: 'E_COPY' })
    await expect(separateFolders(handle({ isSameEntry: async () => Promise.reject(new Error('x')) }), handle())).rejects.toMatchObject({ code: 'E_COPY' })
  })
})

describe('download offer', () => {
  test('clicks a hidden link and revokes the address later', () => {
    vi.useFakeTimers()
    const clicks: string[] = []
    const link = { href: '', download: '', rel: '', click: () => clicks.push(link.download), remove: () => {} }
    const document = { createElement: () => link, body: { append: () => {} } } as unknown as Document
    const revoked: string[] = []
    offerDownload(document, { createObjectURL: () => 'blob:x', revokeObjectURL: (url) => revoked.push(url) })('opendot--a', new Blob([]))
    expect(clicks).toEqual(['opendot--a'])
    expect(revoked).toEqual([])
    vi.advanceTimersByTime(61000)
    expect(revoked).toEqual(['blob:x'])
    vi.useRealTimers()
  })

  test('spaces out many files, because a browser drops a burst of downloads', () => {
    vi.useFakeTimers()
    const start = Date.now()
    const clicks: { name: string; at: number }[] = []
    const document = {
      createElement: () => {
        const link = { href: '', download: '', rel: '', click: () => clicks.push({ name: link.download, at: Date.now() - start }), remove: () => {} }
        return link
      },
      body: { append: () => {} },
    } as unknown as Document
    const offer = offerDownload(document, { createObjectURL: () => 'blob:x', revokeObjectURL: () => {} })
    for (let index = 0; index < 30; index++) offer(`opendot--${index}`, new Blob([]))
    expect(clicks).toHaveLength(1)
    vi.advanceTimersByTime(30000)
    expect(clicks.map(({ name }) => name)).toEqual(Array.from({ length: 30 }, (_, index) => `opendot--${index}`))
    for (const { at } of clicks) expect(clicks.filter((other) => other.at >= at && other.at < at + 1000).length).toBeLessThan(10)
    vi.useRealTimers()
  })
})

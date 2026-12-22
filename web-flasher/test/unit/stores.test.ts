import { describe, expect, test, vi } from 'vitest'
import { DownloadStore, FolderStore, MemoryStore, flatName, load, save } from '../../src/core/store'
import { GuardedStore, offerDownload, pickFolder, separateFolders } from '../../src/host/storage'

const bytes = (...values: number[]): Uint8Array => Uint8Array.from(values)
const file = (name: string, data: Uint8Array): File => new File([data as BlobPart], name)

describe('download store', () => {
  const make = () => {
    const offered: string[] = []
    return { store: new DownloadStore((name) => offered.push(name)), offered }
  }

  test('offers each file once and the journal only on request', async () => {
    const { store, offered } = make()
    await save(store, 'backup/a.bin', bytes(1, 2, 3))
    await save(store, 'backup/a.bin', bytes(1, 2, 3))
    await save(store, 'session.json', bytes(9))
    expect(offered).toEqual([flatName('backup/a.bin')])
    expect(flatName('backup/a.bin')).toBe('opendot--backup--a.bin')
    store.journal()
    expect(offered).toContain('opendot--session.json')
    expect([...(await load(store, 'backup/a.bin'))]).toEqual([1, 2, 3])
  })

  test('files stay unconfirmed until they are chosen again and match', async () => {
    const { store } = make()
    await save(store, 'backup/a.bin', bytes(1, 2, 3))
    await save(store, 'backup/b.bin', bytes(4))
    await save(store, 'keys/x', bytes(5))
    expect(store.unconfirmed(['backup/']).sort()).toEqual(['backup/a.bin', 'backup/b.bin'])
    expect(store.unconfirmed(['keys/'])).toEqual(['keys/x'])
    const result = await store.confirm([file('opendot--backup--a.bin', bytes(1, 2, 3)), file('unrelated.txt', bytes(1))])
    expect(result).toEqual({ accepted: 1, refused: [] })
    expect(store.unconfirmed(['backup/'])).toEqual(['backup/b.bin'])
  })

  test('a changed file is refused and stays unconfirmed', async () => {
    const { store } = make()
    await save(store, 'backup/a.bin', bytes(1, 2, 3))
    const result = await store.confirm([file('opendot--backup--a.bin', bytes(1, 2, 4))])
    expect(result).toEqual({ accepted: 0, refused: ['backup/a.bin'] })
    expect(store.unconfirmed(['backup/'])).toEqual(['backup/a.bin'])
    expect([...(await load(store, 'backup/a.bin'))]).toEqual([1, 2, 3])
  })

  test('a file chosen from an earlier session is accepted as its own copy', async () => {
    const { store } = make()
    const result = await store.confirm([file('opendot--session.json', bytes(7, 7))])
    expect(result.accepted).toBe(1)
    expect([...(await load(store, 'session.json'))]).toEqual([7, 7])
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
})

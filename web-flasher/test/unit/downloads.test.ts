import { beforeEach, describe, expect, test, vi } from 'vitest'
import { utf8 } from '../../src/core/bytes'
import { newJournal, type Journal } from '../../src/core/journal'
import { sha } from '../../src/core/bytes'
import { openDownloadSession, type BrowserEnvironment } from '../../src/host/browser'
import type { Keep } from '../../src/host/mirror'

const NONCE = '0123456789abcdef'

let saved: { name: string; blob: Blob }[] = []
let kept: Map<string, Journal>

const environment = (keep: Keep | null): BrowserEnvironment => {
  const blobs = new Map<string, Blob>()
  return {
    navigator: {},
    document: {
      createElement: () => {
        const link = { href: '', download: '', style: {}, click: () => saved.push({ name: link.download, blob: blobs.get(link.href) as Blob }), remove: () => {} }
        return link
      },
      body: { append: () => {}, appendChild: () => {} },
      visibilityState: 'visible',
      addEventListener: () => {},
      removeEventListener: () => {},
    },
    URL: {
      createObjectURL: (blob: Blob) => {
        const url = `blob:${blobs.size}`
        blobs.set(url, blob)
        return url
      },
      revokeObjectURL: () => {},
    },
    addEventListener: () => {},
    removeEventListener: () => {},
    keep,
  } as unknown as BrowserEnvironment
}

const keep = (): Keep => ({ get: async (nonce) => kept.get(nonce) ?? null, set: async (nonce, value) => void kept.set(nonce, structuredClone(value)) })
const file = (name: string, data: string): File => new File([data], name)
const session = (over: Partial<Journal>, number = 1): File =>
  file(`opendot--session-000${number}.json`, JSON.stringify({ ...newJournal(), nonce: NONCE, ...over }))

const part = { mtd: 0, index: 0, offset: 0, length: 4, bytes: 4, sha256: sha(utf8('part')), ecc: [], boot: 'x' }
const manifest = file('opendot--backup--manifest-0001.json', JSON.stringify({ version: 1, mtds: [], parts: [part], complete: true }))
const uboot = file('opendot--package--uboot', 'uboot')

const opened: Partial<Journal> = {
  revision: 4,
  attached: true,
  idmePeb: 4,
  volumes: { idme_nand: '1'.repeat(64) },
  files: {
    'old/boot_a': { path: 'old/boot_a', bytes: 3, sha256: sha(utf8('old')), full: '2'.repeat(64) },
    'new/uboot': { path: 'package/uboot', bytes: 5, sha256: sha(utf8('uboot')), full: '3'.repeat(64) },
  },
}

beforeEach(() => {
  saved = []
  kept = new Map()
})

describe('a session in the downloads folder', () => {
  test('keeps its journal in the browser and offers it as a numbered file', async () => {
    const session = await openDownloadSession(environment(keep()), [])
    const { nonce } = session.client.snapshot()
    expect(kept.get(nonce)?.revision).toBe(1)
    expect(saved).toEqual([])
    session.saveJournal?.()
    expect(saved.map(({ name }) => name)).toEqual(['opendot--session-0001.json'])
    expect(session.client.snapshot().unconfirmed).toEqual(['session.json'])
    const [offer] = saved as [{ name: string; blob: Blob }]
    await session.confirmFiles?.([new File([offer.blob], offer.name)])
    expect(session.client.snapshot().unconfirmed).toEqual([])
    await session.close()
  })

  test('goes on with the newer journal that the browser kept', async () => {
    kept.set(NONCE, { ...newJournal(), ...opened, nonce: NONCE, revision: 9, mode: 'rollback', rollback: 'write' } as Journal)
    const files = [session(opened), file('opendot--old--boot_a', 'old'), file('opendot--backup--mtd0--0000', 'part'), manifest, uboot]
    const found = await openDownloadSession(environment(keep()), files)
    expect(found.client.snapshot().at).toBe('rollback/write')
    await found.close()
    const alone = await openDownloadSession(environment(null), files)
    expect(alone.client.snapshot().mode).toBe('forward')
    await alone.close()
  })

  test('names what is missing for the way back and refuses other files', async () => {
    const env = environment(null)
    await expect(openDownloadSession(env, [session(opened)])).rejects.toMatchObject({ code: 'E_FILE', message: expect.stringContaining('old/boot_a') })
    await expect(openDownloadSession(env, [session(opened), file('opendot--old--boot_a', 'new')])).rejects.toMatchObject({
      code: 'E_FILE', message: expect.stringContaining('not the ones of this session'),
    })
  })

  test('asks for every part of the backup and for the new U-Boot once the flash was opened', async () => {
    const env = environment(null)
    const files = [session(opened), file('opendot--old--boot_a', 'old'), manifest]
    await expect(openDownloadSession(env, files)).rejects.toMatchObject({ code: 'E_FILE', message: expect.stringMatching(/package\/uboot.*backup\/mtd0\/0000/) })
    await expect(openDownloadSession(env, [...files, uboot, file('opendot--backup--mtd0--0000', 'torn')])).rejects.toMatchObject({
      code: 'E_FILE', message: expect.stringMatching(/not the ones of this session: backup\/mtd0\/0000/),
    })
  })

  test('reports a missing part before reading another corrupt part with a newer attached journal', async () => {
    kept.set(NONCE, { ...newJournal(), nonce: NONCE, ...opened })
    const parts = [part, { ...part, index: 1, offset: 4 }]
    const list = file(manifest.name, JSON.stringify({ version: 1, mtds: [], parts, complete: true }))
    const torn = file('opendot--backup--mtd0--0000', 'torn')
    const read = vi.spyOn(torn, 'slice')
    const files = [session({}), file('opendot--old--boot_a', 'old'), list, uboot, torn]
    await expect(openDownloadSession(environment(keep()), files)).rejects.toMatchObject({
      code: 'E_FILE', message: expect.stringMatching(/needs more files of this session: backup\/mtd0\/0001/),
    })
    expect(read).not.toHaveBeenCalled()
  })

  test('skips backup reads without a manifest but still rejects a wrong original file', async () => {
    const backup = file('opendot--backup--mtd0--0000', 'part')
    const read = vi.spyOn(backup, 'slice')
    await expect(openDownloadSession(environment(null), [session(opened), backup, file('opendot--old--boot_a', 'new')])).rejects.toMatchObject({
      code: 'E_FILE', message: expect.stringMatching(/not the ones of this session: old\/boot_a/),
    })
    expect(read).not.toHaveBeenCalled()
  })

  test('accepts a matching browser-renamed copy even with a corrupt duplicate', async () => {
    const files = [session(opened), file('opendot--old--boot_a', 'old'), manifest, uboot]
    const copy = file('opendot--backup--mtd0--0000 (1)', 'part')
    const torn = file('opendot--backup--mtd0--0000', 'torn')
    for (const copies of [[copy], [torn, copy]]) {
      const found = await openDownloadSession(environment(null), [...files, ...copies])
      expect(found.client.snapshot().canRollback).toBe(true)
      await found.close()
    }
  })

  test('still reads selected parts without a manifest before attachment', async () => {
    const backup = file('opendot--backup--mtd0--0000', 'part')
    const read = vi.spyOn(backup, 'slice')
    const found = await openDownloadSession(environment(null), [session({}), backup])
    expect(read).toHaveBeenCalled()
    await found.close()
  })

  test('says when the browser could not keep the journal', async () => {
    const good = await openDownloadSession(environment(keep()), [])
    expect(good.client.snapshot().kept).toBe(true)
    await good.close()
    const full = await openDownloadSession(environment({ ...keep(), set: async () => Promise.reject(new Error('quota')) }), [])
    expect(full.client.snapshot().kept).toBe(false)
    await full.close()
    const none = await openDownloadSession(environment(null), [])
    expect(none.client.snapshot().kept).toBe(false)
    await none.close()
  })
})

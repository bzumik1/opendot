import { beforeEach, describe, expect, test } from 'vitest'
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

const opened: Partial<Journal> = {
  revision: 4,
  attached: true,
  idmePeb: 4,
  volumes: { idme_nand: '1'.repeat(64) },
  files: { 'old/boot_a': { path: 'old/boot_a', bytes: 3, sha256: sha(utf8('old')), full: '2'.repeat(64) } },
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
    const files = [session(opened), file('opendot--old--boot_a', 'old'), file('opendot--backup--manifest-0001.json', '{}')]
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
})

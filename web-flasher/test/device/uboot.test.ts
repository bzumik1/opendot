import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterAll, describe, expect, test } from 'vitest'
import { sha } from '../../src/core/bytes'
import { checkUboot } from '../../src/core/package'
import { MemoryStore, save } from '../../src/core/store'
import { inspectNewPair, inspectPair, inspectSingle, inspectUboot } from '../../src/core/uboot'
import { device } from '../../testkit/setup'

const work = mkdtempSync(join(tmpdir(), 'opendot-uboot-'))
const dir = join(work, 'files')
const kit = process.env.OPENDOT_KIT_DIR
execFileSync('python3', [device, 'fixtures', dir, ...(kit ? [kit] : [])], { stdio: 'inherit' })
afterAll(() => rmSync(work, { recursive: true, force: true }))

const read = (name: string): Uint8Array<ArrayBuffer> => new Uint8Array(readFileSync(join(dir, name)))
const index = JSON.parse(readFileSync(join(dir, 'index.json'), 'utf8')) as { good: string[]; bad: Record<string, string>; pairs: [string, string, boolean][] }

describe('U-Boot files', () => {
  test.each(index.good)('takes %s', (name) => {
    const stamp = inspectUboot(read(name))
    const plain = /plain|kit-new/.test(name)
    expect(stamp?.slot ?? null).toBe(plain ? null : name.slice(-1))
    if (plain) expect(() => inspectSingle(read(name))).not.toThrow()
    else expect(() => inspectSingle(read(name))).toThrow('one half of a stamped pair')
  })

  test.each(Object.entries(index.bad))('refuses %s', (name, reason) => {
    let message = ''
    try {
      inspectUboot(read(name))
    } catch (error) {
      message = (error as Error).message
    }
    expect(message).not.toBe('')
    expect(message).toContain(reason)
  })

  test.each(index.pairs)('%s with %s is a pair: %s', (a, b, good) => {
    if (good) expect(inspectPair(read(a), read(b)).a.id).not.toBe(inspectPair(read(a), read(b)).b.id)
    else expect(() => inspectPair(read(a), read(b))).toThrow()
    if (good && !a.includes('installed')) expect(inspectNewPair(read(a), read(b))).toEqual(inspectPair(read(a), read(b)))
    else expect(() => inspectNewPair(read(a), read(b))).toThrow(good ? 'do not name linux' : '')
  })
})

describe('the choice of U-Boot', () => {
  const [a, b, plain] = [read('pair-a'), read('pair-b'), read('plain')]
  const store = async (files: Record<string, Uint8Array>): Promise<MemoryStore> => {
    const made = new MemoryStore()
    for (const [name, data] of Object.entries(files)) await save(made, `package/${name}`, data)
    return made
  }
  const none = { single: '', a: '', b: '' }

  test('one file or a pair', async () => {
    const both = await store({ uboot: plain, uboot_a: a, uboot_b: b })
    await expect(checkUboot(both, { ...none, single: sha(plain) })).resolves.toMatchObject({ uboot: { sha256: sha(plain) }, pair: null })
    await expect(checkUboot(both, { ...none, a: sha(a), b: sha(b) })).resolves.toMatchObject({ uboot: null, pair: { a: { sha256: sha(a) }, b: { sha256: sha(b) } } })
  })

  test('refuses a mixture, half a pair, exchanged files and a wrong sum', async () => {
    const both = await store({ uboot: plain, uboot_a: a, uboot_b: b })
    await expect(checkUboot(both, { single: sha(plain), a: sha(a), b: sha(b) })).rejects.toThrow('not both')
    await expect(checkUboot(both, { ...none, a: sha(a) })).rejects.toThrow('both U-Boot files')
    await expect(checkUboot(both, { ...none, b: sha(b) })).rejects.toThrow('both U-Boot files')
    await expect(checkUboot(both, none)).rejects.toThrow('SHA-256 that you entered')
    await expect(checkUboot(both, { ...none, a: sha(b), b: sha(a) })).rejects.toThrow('copy A does not have the SHA-256')
    await expect(checkUboot(await store({ uboot_a: a }), { ...none, a: sha(a), b: sha(b) })).rejects.toThrow('copy B is missing')
    await expect(checkUboot(await store({ uboot_a: b, uboot_b: a }), { ...none, a: sha(b), b: sha(a) })).rejects.toThrow('stamped for copy B')
    await expect(checkUboot(await store({ uboot: a }), { ...none, single: sha(a) })).rejects.toThrow('one half of a stamped pair')
    const other = read('other-b')
    await expect(checkUboot(await store({ uboot_a: a, uboot_b: other }), { ...none, a: sha(a), b: sha(other) })).rejects.toThrow('no pair')
  })

  test('refuses a new pair that names another os', async () => {
    const [first, second] = [read('installed-a'), read('installed-b')]
    await expect(checkUboot(await store({ uboot_a: first, uboot_b: second }), { ...none, a: sha(first), b: sha(second) })).rejects.toMatchObject({ code: 'E_PACKAGE', message: expect.stringContaining('do not name linux') as string })
  })
})

import { describe, expect, test } from 'vitest'
import { ed25519 } from '@noble/curves/ed25519.js'
import { hex, sha, utf8, type Bytes } from '../../src/core/bytes'
import type { Build } from '../../src/core/package'
import { PACKAGE_FILES, approvedText, checkApproved, checkContainer, checkVersion, openApproved, parseSums, stamped, versionOk } from '../../src/core/package'
import { plan } from '../../src/core/plan'
import { MemoryStore, save } from '../../src/core/store'
import { be, tree, uboot } from './fit'
import { squashfs } from './vectors'

const SUM = (version: string, files: Record<string, Uint8Array>): string =>
  PACKAGE_FILES.map((name) => `${sha(files[name] as Uint8Array)}  ${version}/${name}\n`).join('')

const files = (): Record<string, Uint8Array> => {
  const system = squashfs(5000, 8192, 3, 1)
  return {
    ORIGIN: utf8(`repo x\ncommit ${'a'.repeat(40)}\n`),
    'cannoli-612-Image': Uint8Array.of(1, 2, 3),
    'cannoli-612.itb': uboot(be(2)),
    'mt8519-amazon-cannoli-ro.dtb': Uint8Array.of(4),
    'system-cannoli-base.manifest': utf8(`format 1\nslot-policy uboot\nbytes ${8192}\nsha256 ${sha(system)}\n`),
    'system-cannoli-base.sqfs': system,
  }
}

const filled = async (version: string, data: Record<string, Uint8Array>): Promise<MemoryStore> => {
  const store = new MemoryStore()
  for (const [name, bytes] of Object.entries(data)) await save(store, `package/${version}/${name}`, bytes)
  return store
}

describe('package rules', () => {
  test('version names refuse path tricks', () => {
    for (const bad of ['', '.', '..', 'a/b', 'a--b', '-a', '.a', 'a..b', 'x'.repeat(65), 'a b', 'a\\b']) expect(versionOk(bad), bad).toBe(false)
    for (const good of ['v1', '2026.12.1-rc1', 'a_b']) expect(versionOk(good), good).toBe(true)
  })

  test('SHA256SUMS lines are strict', () => {
    const data = files()
    const good = SUM('v1', data)
    expect(parseSums(good).get('v1')?.size).toBe(PACKAGE_FILES.length)
    expect(() => parseSums(good.slice(0, -1))).toThrow('newline')
    expect(() => parseSums(good.replace('v1/ORIGIN', 'v1/../ORIGIN'))).toThrow()
    expect(() => parseSums(good.replace('v1/ORIGIN', 'v1/OTHER'))).toThrow('unexpected file')
    expect(() => parseSums(good.replace('v1/ORIGIN', 'a--b/ORIGIN'))).toThrow('unexpected file')
    expect(() => parseSums(good.replace('  ', ' '))).toThrow('line that this release format')
    expect(() => parseSums(good + good.split('\n')[0] + '\n')).toThrow('twice')
    expect(() => parseSums(good.split('\n').slice(1).join('\n'))).toThrow('does not list every file')
    expect(() => parseSums(good.replace('v1/ORIGIN', '/etc/ORIGIN'))).toThrow()
    expect(parseSums(good.replaceAll('  v1', '  ./v1')).has('v1')).toBe(true)
  })

  test('a good version passes, and bad ones are named', async () => {
    const data = files()
    const sums = parseSums(SUM('v1', data))
    const good = await checkVersion(await filled('v1', data), 'v1', sums, 'a')
    expect(good.system.bytes).toBe(8192)
    expect(good.version).toBe('v1')
    await expect(checkVersion(await filled('v1', data), 'v2', sums, 'a')).rejects.toThrow('no version v2')
    const missing = await filled('v1', data)
    await missing.remove('package/v1/ORIGIN')
    await expect(checkVersion(missing, 'v1', sums, 'a')).rejects.toThrow('ORIGIN is missing')
    const changed = await filled('v1', { ...data, ORIGIN: utf8(`repo y\ncommit ${'a'.repeat(40)}\n`) })
    await expect(checkVersion(changed, 'v1', sums, 'a')).rejects.toThrow('does not match SHA256SUMS')
    const noCommit = { ...data, ORIGIN: utf8('repo x\n') }
    await expect(checkVersion(await filled('v1', noCommit), 'v1', parseSums(SUM('v1', noCommit)), 'a')).rejects.toThrow('one commit')
    const twoCommits = { ...data, ORIGIN: utf8(`commit ${'a'.repeat(40)}\ncommit ${'b'.repeat(40)}\n`) }
    await expect(checkVersion(await filled('v1', twoCommits), 'v1', parseSums(SUM('v1', twoCommits)), 'a')).rejects.toThrow('one commit')
  })

  test('a wrong manifest or a cut-off system image is refused', async () => {
    const data = files()
    const manifest = { ...data, 'system-cannoli-base.manifest': utf8('format 1\nslot-policy uboot\nbytes 1\nsha256 x\n') }
    await expect(checkVersion(await filled('v1', manifest), 'v1', parseSums(SUM('v1', manifest)), 'a')).rejects.toThrow('manifest')
    const cut = { ...data, 'system-cannoli-base.sqfs': (data['system-cannoli-base.sqfs'] as Uint8Array).slice(0, 6000) }
    await expect(checkVersion(await filled('v1', cut), 'v1', parseSums(SUM('v1', cut)), 'a')).rejects.toThrow('cut off')
    const notFit = { ...data, 'cannoli-612.itb': Uint8Array.of(1, 2, 3) }
    await expect(checkVersion(await filled('v1', notFit), 'v1', parseSums(SUM('v1', notFit)), 'a')).rejects.toThrow('not a FIT')
  })
})

describe('U-Boot container', () => {
  const size = plan.volumes.find((volume) => volume.name === 'uboot_a')!.lebs * 258048
  const container = (fit: Uint8Array, length = size): Uint8Array => {
    const out = new Uint8Array(length)
    out.set(fit.subarray(0, Math.min(fit.length, length)))
    return out
  }
  const run = async (data: Uint8Array, sum = sha(data)): Promise<unknown> => {
    const store = new MemoryStore()
    await save(store, 'u', data)
    return checkContainer(store, 'u', sum)
  }

  test('accepts anti-rollback 2 only', async () => {
    const version = plan.antiRollbackVersion
    const fit = (value: number): Uint8Array => uboot(be(value))
    const ok = container(fit(version))
    expect(size).toBe(1032192)
    expect(((await run(ok)) as { bytes: number }).bytes).toBe(size)
    await expect(run(container(fit(version + 1)))).rejects.toThrow('anti-rollback version')
    await expect(run(container(fit(version - 1)))).rejects.toThrow('anti-rollback version')
    await expect(run(container(uboot([0, 0, 2])))).rejects.toThrow('damaged')
    const unnamed = container(fit(version))
    unnamed.set([120], unnamed.findIndex((_, at) => String.fromCharCode(...unnamed.subarray(at, at + 21)) === 'anti-rollback-version'))
    await expect(run(unnamed)).rejects.toThrow('anti-rollback version')
    await expect(run(container(uboot(be(version), null)))).rejects.toThrow('anti-rollback version')
    await expect(run(container(uboot(be(version), be(version + 1))))).rejects.toThrow('anti-rollback version')
    const tail = container(fit(version))
    tail[size - 1] = 0xff
    await expect(run(tail)).rejects.toThrow('damaged')
  })

  test('refuses a file that is stamped for one slot', async () => {
    const marked = (change: [number, number][]): Bytes => {
      const file = uboot(be(plan.antiRollbackVersion), be(plan.antiRollbackVersion))
      const stamp = new Uint8Array(64)
      stamp.set(utf8('OpenDot U-Boot 1'))
      for (const [at, value] of change) stamp[at] = value
      return Uint8Array.from([...file, ...stamp])
    }
    expect(stamped(marked([]))).toBe(false)
    expect(stamped(marked([[16, 1], [21, 118]]))).toBe(false)
    for (const at of [20, 32, 63]) expect(stamped(marked([[at, 97]])), String(at)).toBe(true)
    expect(stamped(marked([]).subarray(0, -44))).toBe(true)
    expect(stamped(utf8('OpenDot U-Boot 2'))).toBe(false)
    const inside = tree({
      props: { stamp: [...utf8('OpenDot U-Boot 1'), 0, 0, 0, 1, 97, ...Array<number>(43).fill(0)] },
      children: { configurations: { children: { 'conf-1': { props: { 'anti-rollback-version': be(plan.antiRollbackVersion) } } } } },
    })
    await expect(run(container(inside))).rejects.toThrow('stamped for one of the two copies')
  })

  test('refuses a wrong size, a wrong sum and a file that is no FIT', async () => {
    const ok = container(uboot(be(plan.antiRollbackVersion)))
    await expect(run(container(uboot(be(2)), size - 1))).rejects.toThrow('exactly')
    await expect(run(ok, '0'.repeat(64))).rejects.toThrow('SHA-256 that you entered')
    await expect(run(ok, 'zz')).rejects.toThrow('SHA-256 that you entered')
    await expect(run(new Uint8Array(size).fill(1))).rejects.toThrow('not a FIT')
    const store = new MemoryStore()
    await expect(checkContainer(store, 'none', sha(ok))).rejects.toThrow('missing')
  })
})

describe('approved list', () => {
  const seed = ed25519.utils.randomSecretKey()
  const approver = hex(ed25519.getPublicKey(seed))
  const entry = { version: 'v1', fit: { bytes: 10, sha256: 'a'.repeat(64) }, system: { bytes: 20, sha256: 'b'.repeat(64) } } as unknown as Build

  test('accepts a signed list and matches builds exactly', () => {
    const approved = openApproved(utf8(approvedText(5, [entry], seed)), approver)
    expect(approved.sequence).toBe('5')
    expect(() => checkApproved(approved, [entry])).not.toThrow()
    expect(() => checkApproved(approved, [{ ...entry, version: 'v2' }])).toThrow('not in the list')
    expect(() => checkApproved(approved, [{ ...entry, fit: { ...entry.fit, bytes: 11 } }])).toThrow('exactly these files')
  })

  test('refuses a bad signature, another signer, an edit and a missing signature', () => {
    const text = approvedText(5, [entry], seed)
    expect(() => openApproved(utf8(text.replace('sequence 5', 'sequence 6')), approver)).toThrow('not signed')
    expect(() => openApproved(utf8(text), hex(ed25519.getPublicKey(ed25519.utils.randomSecretKey())))).toThrow('not signed')
    expect(() => openApproved(utf8(text.replace(/signature .*\n$/, '')), approver)).toThrow('no signature')
    expect(() => openApproved(utf8(text.replace(/[0-9a-f]\n$/, (c) => (c[0] === '0' ? '1' : '0') + '\n')), approver)).toThrow('not signed')
    expect(() => openApproved(utf8(`\ufeff${text}`), approver)).toThrow('not signed')
    expect(() => openApproved(new Uint8Array(20000), approver)).toThrow('too long')
    expect(() => openApproved(Uint8Array.of(0xff, 0xfe, 0xfd), approver)).toThrow('not text')
    expect(() => openApproved(utf8(text), 'zz')).toThrow('not signed')
  })
})

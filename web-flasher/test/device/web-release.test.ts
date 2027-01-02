import { ed25519 } from '@noble/curves/ed25519.js'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { beforeAll, describe, expect, test } from 'vitest'
import { base64, concat, hex, sha, utf8, type Bytes } from '../../src/core/bytes'
import { approvedText, FIT, PACKAGE_FILES, SYSTEM } from '../../src/core/package'
import { plan } from '../../src/core/plan'
import type { Bundled } from '../../src/core/release'
import { releaseLoader, type Download } from '../../src/core/web/release'
import { template } from '../../testkit/setup'
import { ramImage, TEST_KEY } from '../../testkit/web-release'

const KEY = new Uint8Array(32).fill(7)
const APPROVER = new Uint8Array(32).fill(9)
const rules = { ...plan, releaseKeys: [TEST_KEY], flasherFits: [sha(utf8('flasher'))] }

type Files = Map<string, Bytes>

let version = ''
let whole: Files

const read = (...path: string[]): Bytes => new Uint8Array(readFileSync(join(template, ...path)))

const digest = (data: Bytes) => ({ bytes: data.length, sha256: sha(data), full: '' })

const listOf = (files: Files, name = version): Bytes => utf8(PACKAGE_FILES.map((file) => `${sha(files.get(file) as Bytes)}  ${name}/${file}\n`).join(''))

const approve = (files: Files, seed = APPROVER): Bytes =>
  utf8(approvedText(1, [{ version, fit: digest(files.get(FIT) as Bytes), system: digest(files.get(SYSTEM) as Bytes) }], seed))

const bundle = (files: Files): Bundled => {
  const sum = (role: string): string => sha(files.get(role) as Bytes)
  const json = JSON.stringify({
    version: 1, product: 'cannoli', name: '1.0', serial: 1,
    files: [...files].map(([role, data]) => ({ role, name: `file-${role}`, bytes: data.length, sha256: sha(data) })),
    approver: hex(ed25519.getPublicKey(APPROVER)),
    checked: { uboot_a: sum('uboot_a'), uboot_b: sum('uboot_b'), system: sum(SYSTEM) },
  })
  return { json, signature: `${hex(ed25519.sign(concat(utf8('opendot release 1\0'), utf8(json)), KEY))}\n`, ramUboot: base64(files.get('ram-uboot') as Bytes) }
}

const served = (files: Files, asked: string[] = []): Download => async (name) => {
  asked.push(name)
  const data = files.get(name.slice(5))
  if (!data) throw new Error('404')
  return new Blob([data]).stream()
}

const changed = (change: (files: Files) => void): Files => {
  const files = new Map(whole)
  change(files)
  return files
}

const loading = (files: Files, from = files, own = rules) => releaseLoader(own, bundle(files), served(from))(() => {})

const refused = (work: Promise<unknown>, message: RegExp): Promise<void> =>
  expect(work).rejects.toMatchObject({ code: 'E_RELEASE', message: expect.stringMatching(message) })

const flip = (data: Bytes, at = data.length - 1): Bytes => {
  const out = data.slice()
  out[at] = (out[at] as number) ^ 1
  return out
}

beforeAll(() => {
  version = new TextDecoder().decode(read('package', 'SHA256SUMS')).split('  ')[1]!.split('/')[0]!
  whole = new Map([
    ['ram-uboot', ramImage()], ['flasher', utf8('flasher')], ['uboot_a', read('uboot_a.fit')], ['uboot_b', read('uboot_b.fit')], ['reboot-arg', read('helper')],
    ...PACKAGE_FILES.map((name): [string, Bytes] => [name, read('package', version, name)]),
  ])
  whole.set('sums', listOf(whole))
  whole.set('approved', approve(whole))
})

describe('the release that the page downloads', () => {
  test('is whole, checked and given out file by file, and the loader that is in the page is not asked for', async () => {
    const asked: string[] = []
    const seen: [number, number][] = []
    const files = await releaseLoader(rules, bundle(whole), served(whole, asked))((done, total) => seen.push([done, total]))
    expect(asked.toSorted()).toEqual([...whole.keys()].filter((role) => role !== 'ram-uboot').map((role) => `file-${role}`).toSorted())
    for (const [role, data] of whole) expect(sha(await files.load(role)), role).toBe(sha(data))
    const system = await files.open(SYSTEM)
    expect([system.size, sha(await system.read(100, 50))]).toEqual([whole.get(SYSTEM)!.length, sha(whole.get(SYSTEM)!.subarray(100, 150))])
    expect(files.stamps.a.id).not.toBe('')
    expect(files.release.name).toBe('1.0')
    const total = [...whole.values()].reduce((sum, data) => sum + data.length, 0)
    expect(seen.at(-1)).toEqual([total, total])
    expect(seen.every(([done], at) => at === 0 || done >= seen[at - 1]![0])).toBe(true)
    await refused(files.open('nothing'), /does not list/)
  })

  test('goes on after a lost connection without loading the finished files again', async () => {
    const asked: string[] = []
    let fails = true
    const load = releaseLoader(rules, bundle(whole), async (name) => {
      if (fails && name === `file-${SYSTEM}`) throw new TypeError('Failed to fetch')
      return served(whole, asked)(name)
    })
    await refused(load(() => {}), /could not be downloaded/)
    const first = asked.length
    fails = false
    await load(() => {})
    expect(asked.length).toBe(whole.size - 1)
    expect(first).toBeGreaterThan(0)
  })

  test.each([
    ['one other bit', (data: Bytes) => flip(data), /not the one of the release/],
    ['a missing end', (data: Bytes) => data.slice(0, -1), /not the one of the release/],
    ['more than was announced', (data: Bytes) => concat(data, new Uint8Array(1)), /longer than the release says/],
  ])('is refused with %s in any file', async (_, change, message) => {
    for (const role of ['flasher', 'uboot_a', SYSTEM, 'approved']) await refused(loading(whole, changed((files) => files.set(role, change(files.get(role)!)))), message)
  })

  test('that breaks off in the middle of a file is refused', async () => {
    const load = releaseLoader(rules, bundle(whole), async () => new ReadableStream({
      start: (controller) => {
        controller.enqueue(new Uint8Array(1))
        controller.error(new TypeError('network error'))
      },
    }))
    await refused(load(() => {}), /could not be downloaded/)
  })

  test('is refused when its signature is right but a part does not fit the rest', async () => {
    const cases: [(files: Files) => void, RegExp][] = [
      [(files) => files.set('flasher', utf8('other')), /installer system/],
      [(files) => files.set('reboot-arg', utf8('other')), /restart tool/],
      [(files) => files.set('uboot_b', files.get('uboot_a')!), /./],
      [(files) => files.set('sums', concat(files.get('sums')!, listOf(files, '9.9.9-z'))), /more or less than one system/],
      [(files) => files.set(FIT, flip(files.get(FIT)!)), /list of the system files/],
      [(files) => {
        files.set(FIT, flip(files.get(FIT)!))
        files.set('sums', listOf(files))
      }, /approved builds/],
      [(files) => files.set('approved', approve(files, KEY)), /not signed by this approver/],
      [(files) => {
        files.set(SYSTEM, flip(files.get(SYSTEM)!))
        files.set('sums', listOf(files))
        files.set('approved', approve(files))
      }, /manifest/],
    ]
    for (const [change, message] of cases) await refused(loading(changed(change)), message)
  })

  test('is refused when it holds the U-Boot that an Echo already has', () =>
    refused(loading(whole, whole, { ...rules, knownUboot: [sha(whole.get('uboot_b')!)] }), /already has/))

  test('is not asked for without a key, without a release and with another signature', async () => {
    const asked: string[] = []
    const none = async (own: typeof rules, bundled: Bundled | null, message: RegExp) => refused(releaseLoader(own, bundled, served(whole, asked))(() => {}), message)
    await none({ ...rules, releaseKeys: [] }, bundle(whole), /no official OpenDot release/)
    await none(rules, null, /no official OpenDot release/)
    await none(rules, { ...bundle(whole), json: bundle(whole).json.replace('1.0', '1.1') }, /not signed/)
    expect(asked).toEqual([])
  })
})

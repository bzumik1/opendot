import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { ed25519 } from '@noble/curves/ed25519.js'
import { beforeAll, describe, expect, test } from 'vitest'
import { ACCESS_FILES, makeAccess, type AccessFiles } from '../../src/core/access'
import { archiveTail, checkArchive, frame, layout, type Expected } from '../../src/core/archive'
import { concat, hex, sha, utf8, type Bytes } from '../../src/core/bytes'
import type { Manifest } from '../../src/core/journal'
import { plan } from '../../src/core/plan'
import { ROLES } from '../../src/core/release'
import { bytesSource, type Source } from '../../src/core/store'
import {
  backupOf, check, manifestBytes, members, noise, pack, rules, sealed, signedRelease, table, unitFiles, wideRules, writeArchive, type Made, type Member,
} from '../../testkit/archive'

const { page } = plan.limits
const chunk = rules.limits.nandChunk
const LIST = 'backup/manifest.json'
const PIECE = 'backup/mtd0/0000'
const UBI = 'backup/mtd7/0000'
const UBI_END = 'backup/mtd7/0001'

let made: Made
let list: Member[]
let file: Bytes
let expected: Expected

beforeAll(() => {
  made = writeArchive()
  file = made.file
  expected = made.expected
  list = members(file)
})

const offsetOf = (name: string): { header: number; data: number; size: number } => {
  let at = 0
  for (const member of members(file)) {
    const found = { header: at, data: at + 512, size: member.data.length }
    if (member.name === name) return found
    at += 512 + Math.ceil(member.data.length / 512) * 512
  }
  throw new Error(name)
}

const refused = (bytes: Bytes, message: RegExp, given: Expected | null = null) =>
  expect(check(bytes, given)).rejects.toMatchObject({ code: 'E_BACKUP', message: expect.stringMatching(message) })

const flipped = (at: number, mask = 1): Bytes => {
  const out = file.slice()
  out[at] = (out[at] as number) ^ mask
  return out
}

const replaced = (name: string, data: Bytes): Member[] => list.map((member) => (member.name === name ? { name, data } : member))

const dataOf = (name: string): Bytes => (list.find((member) => member.name === name) as Member).data

const named = (name: string, as: string): Member[] => list.map((member) => (member.name === name ? { ...member, name: as } : member))

const without = (name: string): Member[] => list.filter((member) => member.name !== name)

const swapped = (one: string, two: string): Member[] => {
  const out = [...list]
  const a = out.findIndex((member) => member.name === one)
  const b = out.findIndex((member) => member.name === two)
  ;[out[a], out[b]] = [out[b] as Member, out[a] as Member]
  return out
}

const rewritten = (change: (manifest: Manifest) => void): Bytes => {
  const manifest = structuredClone(expected.manifest)
  change(manifest)
  return sealed(replaced(LIST, manifestBytes(manifest)))
}

const patched = (name: string, at: number, value: string, seal = true): Bytes => {
  const { header } = offsetOf(name)
  const out = file.slice()
  out.set(utf8(value), header + at)
  if (seal) {
    out.fill(32, header + 148, header + 156)
    const sum = out.subarray(header, header + 512).reduce((total, byte) => total + byte, 0)
    out.set(utf8(`${sum.toString(8).padStart(6, '0')}\0 `), header + 148)
  }
  return out
}

describe('the file', () => {
  test('holds every entry in the canonical order, and the same input gives the same bytes', async () => {
    const names = list.map((member) => member.name)
    expect(names).toEqual([
      ...expected.manifest.parts.map((part) => `backup/mtd${part.mtd}/000${part.index}`),
      ...ROLES.map((role) => `release/${role}`),
      'release.json', 'release.sig',
      ...ACCESS_FILES.map((name) => `unit/${name}`),
      LIST, 'INFO.txt', 'SHA256SUMS',
    ])
    expect(writeArchive().file).toEqual(file)
    const text = new TextDecoder().decode(dataOf('INFO.txt'))
    for (const word of ['Wi-Fi', 'tar -xf']) expect(text).toContain(word)
  })

  test('holds the release files in this order', async () => {
    const roles = [
      'ram-uboot', 'flasher', 'uboot_a', 'uboot_b', 'sums', 'approved', 'reboot-arg',
      'ORIGIN', 'cannoli-612-Image', 'cannoli-612.itb', 'mt8519-amazon-cannoli-ro.dtb', 'system-cannoli-base.manifest', 'system-cannoli-base.sqfs',
    ]
    expect(list.map((member) => member.name).filter((name) => name.startsWith('release/'))).toEqual(roles.map((role) => `release/${role}`))
  })

  test('takes release files that end around a block of the archive', async () => {
    const own = writeArchive(backupOf(), signedRelease('0.0-test', 100, undefined, rules, { sizes: { flasher: 511, sums: 512, approved: 513 } }))
    expect(members(own.file).filter((member) => ['release/flasher', 'release/sums', 'release/approved'].includes(member.name)).map((member) => member.data.length)).toEqual([511, 512, 513])
    await check(own.file)
    await check(own.file, own.expected)
  })

  test('says in INFO.txt that the page cannot return yet and how to check the file', () => {
    const text = new TextDecoder().decode(dataOf('INFO.txt'))
    for (const words of ['heslo', 'password', 'zatím vrátit neumí', 'cannot write it back to the Echo yet', 'za který napíšete jméno tohoto souboru', 'followed by the name of this file', 've složce', 'in the folder']) {
      expect(text).toContain(words)
    }
    for (const words of ['původní', 'original']) expect(text).not.toContain(words)
  })

  test.each(['manifest', 'release.json', 'release.sig', 'unit'])('is judged against the %s the page had when the check began', async (what) => {
    const given: Expected = structuredClone(expected)
    const whole = bytesSource(file)
    const change = () => {
      if (what === 'manifest') (given.manifest.parts[0] as Manifest['parts'][number]).boot = 'later'
      if (what === 'release.json') given.signed.json.fill(0)
      if (what === 'release.sig') given.signed.signature.fill(0)
      if (what === 'unit') given.unit.login.fill(0)
    }
    await checkArchive(rules, { size: whole.size, read: (offset, length) => (change(), whole.read(offset, length)) }, given)
  })

  test('is judged by the bytes that were hashed, also when the source changes them afterwards', async () => {
    const shared = file.slice()
    const source: Source = { size: shared.length, read: async (offset, length) => shared.subarray(offset, offset + length) }
    const found = await checkArchive(rules, source, expected, (done) => shared.fill(0x55, 0, done))
    expect(found.sha256).toBe(createHash('sha256').update(file).digest('hex'))
  })

  test('the fixed part is known before the tail, and the tail ends it', async () => {
    const { signed, manifest, unit } = expected
    const signature = signedRelease()
    const fixed = layout(rules, manifest.mtds, signature.release, signed.json.length, signed.signature.length)
    expect(fixed.tail).toBe(offsetOf('unit/login').header)
    for (const entry of fixed.entries) expect({ header: entry.header, data: entry.data, size: entry.size }).toEqual(offsetOf(entry.name))
    const tail = archiveTail(rules, manifest, signed, unit)
    expect(file.subarray(fixed.tail)).toEqual(tail)
    expect(tail.subarray(-1024).every((byte) => byte === 0)).toBe(true)
    expect(tail.length % 512).toBe(0)
  })

  test('passes, with and without what the page knows, and reports the whole file', async () => {
    for (const given of [null, expected]) {
      const found = await check(file, given)
      expect(found.size).toBe(file.length)
      expect(found.sha256).toBe(createHash('sha256').update(file).digest('hex'))
      expect(found.manifest).toEqual(expected.manifest)
      expect(found.release.name).toBe('0.0-test')
      for (const member of list) {
        const source = found.open(member.name) as Source
        expect(source.size).toBe(member.data.length)
        expect(sha(await source.read(0, source.size))).toBe(sha(member.data))
      }
      expect(found.open('unit/other')).toBeNull()
      const login = found.open('unit/login') as Source
      expect(await login.read(login.size - 2, 2)).toEqual(dataOf('unit/login').subarray(-2))
      expect((await login.read(login.size, 0)).length).toBe(0)
    }
  })

  test.each<[string, number, number]>([
    ['before the entry', -1, 1],
    ['of a negative length', 1, -1],
    ['from half a byte', 0.5, 1],
    ['of half a byte', 0, 1.5],
    ['of one byte too many', 0, 1],
    ['behind the entry', 1, 0],
    ['from no number', Number.NaN, 1],
  ])('gives no range %s', async (_, offset, length) => {
    const login = (await check(file)).open('unit/login') as Source
    const [from, much] = offset === 0 && length === 1 ? [0, login.size + 1] : offset === 1 && length === 0 ? [login.size + 1, 0] : [offset, length]
    await expect(login.read(from, much)).rejects.toMatchObject({ code: 'E_BACKUP', message: expect.stringMatching(/range that is not inside/) })
  })

  test('holds real pieces of 4 MiB', async () => {
    const wide = writeArchive(backupOf(table(17), 5000, wideRules), signedRelease(), unitFiles(), wideRules)
    const found = await checkArchive(wideRules, bytesSource(wide.file), wide.expected)
    expect(found.manifest.parts.map((part) => part.length).slice(-2)).toEqual([4194304, plan.limits.peb])
    expect(found.open(UBI)!.size).toBe(4194304 + (4194304 / page) * plan.limits.oob)
  })

  test('takes the access files as this installer makes them', async () => {
    const own = writeArchive(backupOf(), signedRelease(), await makeAccess('Žluťoučký kůň', ' "quoted" \\ ~ '))
    await check(own.file)
    await check(own.file, own.expected)
  })

  test('is read once, in order, in blocks of at most 4 MiB, with progress', async () => {
    const reads: [number, number][] = []
    const seen: [number, number][] = []
    const source = bytesSource(file)
    await checkArchive(rules, { size: source.size, read: (offset, length) => (reads.push([offset, length]), source.read(offset, length)) }, null, (done, total) => seen.push([done, total]))
    let at = 0
    for (const [offset, length] of reads) {
      expect(offset).toBe(at)
      expect(length).toBeLessThanOrEqual(4194304)
      at += length
    }
    expect(at).toBe(file.length)
    expect(seen.at(-1)).toEqual([file.length, file.length])
    expect(seen.length).toBe(reads.length)
  })

  test('is opened and verified by tar and shasum', () => {
    const folder = mkdtempSync(join(tmpdir(), 'opendot-archive-'))
    try {
      writeFileSync(join(folder, 'backup.tar'), file)
      const listing = execFileSync('tar', ['-tvf', 'backup.tar'], { cwd: folder, encoding: 'utf8' }).trim().split('\n')
      expect(listing.length).toBe(list.length)
      for (const line of listing) expect(line.startsWith('-rw-------')).toBe(true)
      execFileSync('tar', ['-xf', 'backup.tar'], { cwd: folder })
      const checked = execFileSync('shasum', ['-a', '256', '-c', 'SHA256SUMS'], { cwd: folder, encoding: 'utf8' }).trim().split('\n')
      expect(checked.length).toBe(list.length - 1)
      for (const member of list) expect(sha(new Uint8Array(readFileSync(join(folder, member.name))))).toBe(sha(member.data))
    } finally {
      rmSync(folder, { recursive: true, force: true })
    }
  })
})

describe('a damaged file is refused', () => {
  test('cut off anywhere or longer than it should be', async () => {
    const places = [0, 1, 511, 512, 513, offsetOf(UBI).data + 400000, offsetOf('unit/login').header, offsetOf('unit/login').data + 3, offsetOf('SHA256SUMS').data, file.length - 1024, file.length - 512, file.length - 1]
    for (const length of places) {
      for (const given of [null, expected]) {
        const whole = bytesSource(file.subarray(0, length))
        const read: Source['read'] = async (offset, size) => {
          if (size === 0) throw new Error('nothing was asked for')
          return whole.read(offset, size)
        }
        await expect(checkArchive(rules, { size: whole.size, read }, given)).rejects.toMatchObject({ code: 'E_BACKUP', message: expect.stringMatching(/cut off/) })
      }
    }
    for (const extra of [new Uint8Array(1), new Uint8Array(512), new Uint8Array(10240)]) await refused(concat(file, extra), /longer than it should be/)
  })

  test.each<[string, () => Bytes]>([
    ['another mode', () => patched(PIECE, 100, '0000644\0')],
    ['another owner', () => patched(PIECE, 108, '0000001\0')],
    ['another group', () => patched(PIECE, 116, '0000001\0')],
    ['another time', () => patched(PIECE, 136, '00000000001\0')],
    ['a user name', () => patched(PIECE, 265, 'root')],
    ['a group name', () => patched(PIECE, 297, 'root')],
    ['a hard link', () => patched('unit/login', 156, '1')],
    ['a symbolic link', () => patched('unit/login', 156, '2')],
    ['a link name', () => patched('unit/login', 157, 'x')],
    ['a directory', () => patched('unit/login', 156, '5')],
    ['an extension header', () => patched('unit/login', 156, 'x')],
    ['the old type', () => patched('unit/login', 156, '\0')],
    ['a prefix', () => patched(PIECE, 345, 'x')],
    ['device numbers', () => patched(PIECE, 329, '0000000\0')],
    ['the format of GNU tar', () => patched(PIECE, 257, 'ustar  \0')],
    ['a wrong checksum', () => patched(PIECE, 148, '000000\0 ', false)],
    ['a size in base 256', () => patched('unit/login', 124, '\x01\0\0\0\0\0\0\0\0\0\0\x01')],
    ['a size with a space', () => patched('unit/login', 135, ' ')],
    ['a size that is no number', () => patched('unit/login', 124, '00000000NaN')],
    ['no size', () => patched('unit/login', 124, '\0'.repeat(12))],
    ['a letter outside ASCII in the name', () => patched('unit/login', 0, 'é')],
    ['bytes behind the name', () => patched('unit/login', 20, 'x')],
  ])('with a header that has %s', async (_, make) => {
    await refused(make(), /header that this installer does not write/)
    await refused(make(), /header that this installer does not write/, expected)
  })

  test('with bytes in the padding', async () => {
    const padded = list.filter((member) => member.data.length % 512 !== 0).map((member) => member.name)
    expect(padded).toEqual(expect.arrayContaining(['release/flasher', 'release.json', 'unit/login', LIST, 'INFO.txt', 'SHA256SUMS']))
    for (const name of padded) {
      const { data, size } = offsetOf(name)
      for (const at of [data + size, data + Math.ceil(size / 512) * 512 - 1]) {
        await refused(flipped(at), /is not empty/)
        await refused(flipped(at), /is not empty/, expected)
      }
    }
  })

  test('with damaged end blocks', async () => {
    for (const given of [null, expected]) {
      await refused(flipped(file.length - 1024), /header that this installer does not write/, given)
      await refused(flipped(file.length - 513), /header that this installer does not write/, given)
      await refused(flipped(file.length - 512), /end of the backup file is damaged/, given)
      await refused(flipped(file.length - 1), /end of the backup file is damaged/, given)
    }
  })

  const kinds = [PIECE, UBI, UBI_END, 'release/ram-uboot', 'release/uboot_a', 'release/system-cannoli-base.sqfs', 'release.json', 'release.sig', ...ACCESS_FILES.map((name) => `unit/${name}`), LIST, 'INFO.txt', 'SHA256SUMS']

  test.each(kinds)('with one bit flipped in %s', async (name) => {
    const { header, data, size } = offsetOf(name)
    const places = [header, header + 130, header + 511, data, data + size - 1]
    if (size % 512 !== 0) places.push(data + size)
    for (const at of places) {
      for (const given of [null, expected]) await refused(flipped(at), /./, given)
    }
  })

  test.each<[string, RegExp, () => Member[]]>([
    ['an unknown name', /holds something else where unit\/login belongs/, () => named('unit/login', 'evil')],
    ['an absolute name', /holds something else where unit\/login belongs/, () => named('unit/login', '/etc/passwd')],
    ['a name with ..', /holds something else where unit\/login belongs/, () => named('unit/login', 'unit/../login')],
    ['control characters in a name', /holds something else where unit\/login belongs/, () => named('unit/login', 'a\x1bb')],
    ['a missing unit file', /where unit\/login belongs/, () => without('unit/login')],
    ['a missing release file', /where release\/flasher belongs/, () => without('release/flasher')],
    ['a missing list', /where backup\/manifest\.json belongs/, () => without(LIST)],
    ['no SHA256SUMS', /ends before SHA256SUMS/, () => without('SHA256SUMS')],
    ['a file twice', /where unit\/host\.pub belongs/, () => [...list.slice(0, list.findIndex((member) => member.name === 'unit/host.pub')), ...list.slice(list.findIndex((member) => member.name === 'unit/login'))]],
    ['files in another order', /where unit\/login belongs/, () => swapped('unit/login', 'unit/host.pub')],
    ['release files in another order', /where release\/ram-uboot belongs/, () => swapped('release/ram-uboot', 'release/flasher')],
    ['something behind the last entry', /holds more than it should/, () => [...list, { name: 'more', data: new Uint8Array(3) }]],
    ['a second SHA256SUMS', /holds more than it should/, () => [...list, list.at(-1) as Member]],
  ])('with %s', async (_, message, make) => {
    await refused(pack(make()), message)
    await refused(pack(make()), message, expected)
  })

  test.each<[string, RegExp, () => Member[]]>([
    ['a missing piece', /pieces in the backup file are not the ones of its list/, () => without(UBI_END)],
    ['a piece twice', /pieces in the backup file are not the ones of its list/, () => [list[0] as Member, ...list]],
    ['pieces in another order', /pieces in the backup file are not the ones of its list/, () => swapped(PIECE, 'backup/mtd1/0000')],
    ['a piece with another name', /pieces in the backup file are not the ones of its list/, () => named(PIECE, 'backup/mtd0/../../x')],
    ['a piece that is shorter than the list says', /pieces in the backup file are not the ones of its list/, () => {
      const data = dataOf(PIECE).slice(0, -1)
      const manifest = structuredClone(expected.manifest)
      ;(manifest.parts[0] as Manifest['parts'][number]).sha256 = sha(data)
      return replaced(PIECE, data).map((member) => (member.name === LIST ? { name: LIST, data: manifestBytes(manifest) } : member))
    }],
  ])('with %s', async (_, message, make) => {
    await refused(sealed(make()), message)
    await refused(sealed(make()), /./, expected)
  })

  test('without saying a name that it holds', async () => {
    const foreign = 'backup/mtd<b>Call 123</b>'
    const oversize = concat(frame(foreign, chunk * 2).header)
    await expect(check(oversize)).rejects.toMatchObject({ code: 'E_BACKUP', message: 'Piece 1 has another size than it should.' })
    const bytes = pack([{ name: foreign, data: new Uint8Array(1) }])
    bytes[513] = 1
    await expect(check(bytes)).rejects.toMatchObject({ code: 'E_BACKUP', message: 'Piece 1: the space behind it is not empty.' })
    await expect(check(pack(named('unit/login', 'Call-123')))).rejects.toMatchObject({ code: 'E_BACKUP', message: 'The backup file holds something else where unit/login belongs.' })
  })

  test('with more pieces than a flash can have', async () => {
    const many = Array.from({ length: 2 ** 32 / chunk + 9 }, () => ({ name: PIECE, data: new Uint8Array(0) }))
    await refused(pack(many), /too many pieces/)
    await refused(pack(many.slice(1)), /ends before release\/ram-uboot/)
  })

  test.each<[string, string, number]>([
    ['a piece', PIECE, chunk + (chunk / page) * plan.limits.oob + 1],
    ['a release file', 'release/flasher', plan.limits.maxFit + 1],
    ['the release description', 'release.json', 16385],
    ['the signature', 'release.sig', 130],
    ['an access file', 'unit/login', 4097],
  ])('with a size of %s over its limit, before it is read', async (_, name, size) => {
    const cut = concat(file.subarray(0, offsetOf(name).header), frame(name, size).header)
    await refused(cut, /has another size than it should/)
    await refused(concat(file.subarray(0, offsetOf(name).header), frame(name, size - 1).header), /cut off/)
  })

  test('with a list of the pieces over its limit, before it is read, saying why', async () => {
    const start = file.subarray(0, offsetOf(LIST).header)
    await refused(concat(start, frame(LIST, 1048577).header), /too many places of the flash could not be read/)
    await refused(concat(start, frame(LIST, 1048576).header), /cut off/)
  })

  test('with an INFO.txt that is not the one of this installer', async () => {
    const changed = dataOf('INFO.txt').slice()
    changed[0] = (changed[0] as number) ^ 1
    for (const given of [null, expected]) {
      await refused(sealed(replaced('INFO.txt', new Uint8Array(0))), /INFO\.txt has another size/, given)
      await refused(sealed(replaced('INFO.txt', concat(dataOf('INFO.txt'), utf8('x')))), /INFO\.txt has another size/, given)
      await refused(sealed(replaced('INFO.txt', changed)), /INFO\.txt is not the one that this installer writes/, given)
    }
  })

  test('with another size than the page knows, before it is read', async () => {
    for (const name of [PIECE, UBI, 'release/flasher', 'release.json', 'release.sig', ...ACCESS_FILES.map((unit) => `unit/${unit}`), LIST]) {
      const { header, size } = offsetOf(name)
      await refused(concat(file.subarray(0, header), frame(name, size - 1).header), /has another size than it should/, expected)
    }
  })

  test('with a SHA256SUMS that is not the list of what it holds', async () => {
    const sums = new TextDecoder().decode(dataOf('SHA256SUMS'))
    const lines = sums.split('\n')
    const reordered = [lines[1], lines[0], ...lines.slice(2)].join('\n')
    await refused(pack(replaced('SHA256SUMS', utf8(reordered))), /does not list exactly/)
    await refused(pack(replaced('SHA256SUMS', utf8(sums.replace(/.$/m, '1')))), /does not list exactly/)
    await refused(pack(replaced('SHA256SUMS', utf8(lines.slice(1).join('\n')))), /SHA256SUMS has another size/)
    await refused(pack(replaced('SHA256SUMS', utf8(`${sums}\n`))), /SHA256SUMS has another size/)
  })

  test('with entries whose bytes do not match', async () => {
    const altered = (name: string): Member[] => {
      const data = dataOf(name).slice()
      data[data.length >> 1] = (data[data.length >> 1] as number) ^ 1
      return replaced(name, data)
    }
    await refused(pack(altered(PIECE)), /backup\/mtd0\/0000 is damaged/)
    await refused(sealed(altered(UBI)), /backup\/mtd7\/0000 is damaged/)
    for (const role of ROLES) await refused(sealed(altered(`release/${role}`)), new RegExp(`release/${role.replaceAll('.', '\\.')} is not the file of the signed release`))
    await refused(pack(altered('INFO.txt')), /INFO\.txt is not the one/)
  })
})

describe('the list of the pieces is refused', () => {
  const part = (manifest: Manifest, at = 0): Manifest['parts'][number] => manifest.parts.filter((entry) => entry.mtd === 7)[at] as Manifest['parts'][number]

  test.each<[string, RegExp, () => Bytes]>([
    ['when it is not JSON', /list of the pieces in the backup file is damaged/, () => sealed(replaced(LIST, utf8('{')))],
    ['when it is not text', /list of the pieces in the backup file is damaged/, () => sealed(replaced(LIST, Uint8Array.of(0xff, 0xfe)))],
    ['when it is null', /list of the pieces in the backup file is damaged/, () => sealed(replaced(LIST, utf8('null\n')))],
    ['when a hash is no hash', /list of the pieces in the backup file is damaged/, () => rewritten((manifest) => { part(manifest).sha256 = 'x' })],
    ['when a hash is an object that cannot be a text', /list of the pieces in the backup file is damaged/, () => rewritten((manifest) => { part(manifest).sha256 = { toString: 1, valueOf: 1 } as unknown as string })],
    ['with a key that is not known', /not written the way/, () => sealed(replaced(LIST, utf8(new TextDecoder().decode(dataOf(LIST)).replace('{"version":1,', '{"version":1,"note":1,'))))],
    ['with a key twice', /not written the way/, () => sealed(replaced(LIST, utf8(new TextDecoder().decode(dataOf(LIST)).replace('{"version":1,', '{"version":1,"version":1,'))))],
    ['with other spacing', /not written the way/, () => sealed(replaced(LIST, utf8(`${JSON.stringify(expected.manifest, null, 1)}\n`)))],
    ['without its last line end', /not written the way/, () => sealed(replaced(LIST, dataOf(LIST).slice(0, -1)))],
    ['with another notation of a number', /not written the way/, () => sealed(replaced(LIST, utf8(new TextDecoder().decode(dataOf(LIST)).replace('"version":1,', '"version":1.0,'))))],
    ['of a backup that is not complete', /not complete/, () => rewritten((manifest) => { manifest.complete = false })],
    ['of seven partitions', /flash that this installer does not know/, () => rewritten((manifest) => { manifest.mtds.pop() })],
    ['of a partition of another erase size', /flash that this installer does not know/, () => rewritten((manifest) => { (manifest.mtds[0] as Manifest['mtds'][number]).erase = 131072 })],
    ['of a last partition that is not ubi0', /flash that this installer does not know/, () => rewritten((manifest) => { (manifest.mtds[7] as Manifest['mtds'][number]).name = 'other' })],
    ['of an enormous partition', /flash that this installer does not know/, () => rewritten((manifest) => { (manifest.mtds[0] as Manifest['mtds'][number]).size = 2 ** 50 })],
    ['with a piece less', /does not cover the whole flash/, () => rewritten((manifest) => { manifest.parts.pop() })],
    ['with a piece more', /does not cover the whole flash/, () => rewritten((manifest) => { manifest.parts.push(part(manifest, 1)) })],
    ['with a piece of another partition', /does not cover the whole flash/, () => rewritten((manifest) => { part(manifest).mtd = 6 })],
    ['with another index', /does not cover the whole flash/, () => rewritten((manifest) => { part(manifest).index = 1 })],
    ['with another offset', /does not cover the whole flash/, () => rewritten((manifest) => { part(manifest).offset = page })],
    ['with another length', /does not cover the whole flash/, () => rewritten((manifest) => { part(manifest).length -= page })],
    ['with another raw size', /does not cover the whole flash/, () => rewritten((manifest) => { part(manifest).bytes -= 1 })],
    ['with an error place inside a page', /impossible places/, () => rewritten((manifest) => { part(manifest).ecc = [page + 1] })],
    ['with an error place behind its piece', /impossible places/, () => rewritten((manifest) => { part(manifest).ecc = [part(manifest).length] })],
    ['with an error place before its piece', /impossible places/, () => rewritten((manifest) => { part(manifest, 1).ecc = [0] })],
    ['with error places out of order', /impossible places/, () => rewritten((manifest) => { part(manifest).ecc = [2 * page, page] })],
    ['with an error place twice', /impossible places/, () => rewritten((manifest) => { part(manifest).ecc = [page, page] })],
  ])('%s', async (_, message, make) => {
    await refused(make(), message)
    await refused(make(), /./, expected)
  })

  test('whatever a value of it is replaced with', () => {
    const odd: unknown[] = [null, true, 'x', -1, 1.5, [], {}, { toString: 1, valueOf: 1 }, [{ toString: 1, valueOf: 1 }]]
    const places: ((manifest: Record<string, any>) => [Record<string, unknown>, string])[] = [
      (manifest) => [manifest, 'version'],
      (manifest) => [manifest, 'complete'],
      ...Object.keys(expected.manifest.mtds[0]!).map((key) => (manifest: Record<string, any>): [Record<string, unknown>, string] => [manifest.mtds[0], key]),
      ...Object.keys(expected.manifest.parts[0]!).map((key) => (manifest: Record<string, any>): [Record<string, unknown>, string] => [manifest.parts[0], key]),
    ]
    for (const place of places) {
      for (const value of odd) {
        const manifest = structuredClone(expected.manifest) as unknown as Record<string, any>
        const [holder, key] = place(manifest)
        if (JSON.stringify(holder[key]) === JSON.stringify(value) || ((key === 'name' || key === 'boot') && value === 'x')) continue
        holder[key] = value
        expect(() => archiveTail(rules, manifest as unknown as Manifest, expected.signed, expected.unit), `${key} ${JSON.stringify(value)}`)
          .toThrow(expect.objectContaining({ code: 'E_BACKUP' }))
      }
    }
  })

  test('but its error places may be any pages of the piece', async () => {
    const manifest = structuredClone(expected.manifest)
    part(manifest).ecc = [0, page, part(manifest).length - page]
    part(manifest, 1).ecc = [part(manifest, 1).offset]
    await check(sealed(replaced(LIST, manifestBytes(manifest))))
  })
})

describe('the release is refused', () => {
  test.each([['longer', 798], ['shorter', 796]])('when a file is listed as %s than it is, although its hash is right', async (_, size) => {
    const lying = signedRelease('0.0-test', 100, undefined, rules, {
      listed: (files) => {
        const flasher = files.find((item) => item.role === 'flasher')!
        expect(flasher.bytes).toBe(797)
        flasher.bytes = size
      },
    })
    const bytes = sealed(replaced('release.json', lying.signed.json).map((member) => (member.name === 'release.sig' ? { name: member.name, data: lying.signed.signature } : member)))
    await refused(bytes, /release\/flasher is not the file of the signed release/)
    await refused(bytes, /release\/flasher has another size/, { ...expected, signed: lying.signed })
  })

  test('when the signature does not fit', async () => {
    const signature = dataOf('release.sig').slice()
    signature[0] = signature[0] === 48 ? 49 : 48
    await refused(sealed(replaced('release.sig', signature)), /release inside the backup file was not accepted/)
    const json = utf8(new TextDecoder().decode(dataOf('release.json')).replace('0.0-test', '0.1-test'))
    await refused(sealed(replaced('release.json', json)), /release inside the backup file was not accepted/)
    await expect(checkArchive({ ...rules, releaseKeys: [] }, bytesSource(file), null)).rejects.toMatchObject({ code: 'E_BACKUP' })
    await expect(checkArchive(rules, bytesSource(file), { ...expected, signed: { ...expected.signed, signature } })).rejects.toMatchObject({ code: 'E_BACKUP' })
  })
})

const OTHER_UNIT: AccessFiles = unitFiles(7)

function wifi(change: (text: string) => string): Bytes {
  return utf8(change(new TextDecoder().decode(unitFiles()['access/wpa_supplicant.conf'])))
}

const BAD_UNIT: [keyof AccessFiles, string, Bytes][] = [
  ['login', 'no private key', utf8('secret\n')],
  ['login', 'not text', Uint8Array.of(0xff, 10)],
  ['access/wlan-mac', 'the address of nobody', utf8('00:00:00:00:00:00\n')],
  ['access/wlan-mac', 'the address of a group', utf8(`03${':00'.repeat(4)}:01\n`)],
  ['access/wlan-mac', 'capital letters', utf8('02:00:00:00:00:0A\n')],
  ['host.pub', 'no key line', utf8('ssh-ed25519 AAAA\n')],
  ['access/wpa_supplicant.conf', 'not text', Uint8Array.of(0xff, 10)],
  ['access/wpa_supplicant.conf', 'a line before it', wifi((text) => `country=CZ\n${text}`)],
  ['access/wpa_supplicant.conf', 'a line behind it', wifi((text) => `${text}country=CZ\n`)],
  ['access/wpa_supplicant.conf', 'no last line end', wifi((text) => text.slice(0, -1))],
  ['access/wpa_supplicant.conf', 'CR line ends', wifi((text) => text.replaceAll('\n', '\r\n'))],
  ['access/wpa_supplicant.conf', 'another control folder', wifi((text) => text.replace('/run/wpa_supplicant', '/tmp/wpa_supplicant'))],
  ['access/wpa_supplicant.conf', 'updates allowed', wifi((text) => text.replace('update_config=0', 'update_config=1'))],
  ['access/wpa_supplicant.conf', 'no network name', wifi((text) => text.replace(/ssid=.*/, 'ssid='))],
  ['access/wpa_supplicant.conf', 'a network name of 33 bytes', wifi((text) => text.replace(/ssid=.*/, `ssid=${'61'.repeat(33)}`))],
  ['access/wpa_supplicant.conf', 'half a byte of network name', wifi((text) => text.replace(/ssid=.*/, 'ssid=616'))],
  ['access/wpa_supplicant.conf', 'a network name that is not hex', wifi((text) => text.replace(/ssid=.*/, 'ssid="home"'))],
  ['access/wpa_supplicant.conf', 'another key management', wifi((text) => text.replace('WPA-PSK', 'NONE'))],
  ['access/wpa_supplicant.conf', 'another protocol', wifi((text) => text.replace('proto=RSN', 'proto=WPA'))],
  ['access/wpa_supplicant.conf', 'a short key', wifi((text) => text.replace(/psk=../, 'psk='))],
  ['access/wpa_supplicant.conf', 'a long key', wifi((text) => text.replace('psk=', 'psk=00'))],
  ['access/wpa_supplicant.conf', 'a password in words', wifi((text) => text.replace(/psk=.*/, 'psk="password"'))],
  ['access/wpa_supplicant.conf', 'a second network', wifi((text) => `${text}${text.slice(text.indexOf('network='))}`)],
  ['access/authorized_keys', 'two keys', concat(unitFiles()['access/authorized_keys'], unitFiles(7)['access/authorized_keys'])],
  ['access/dropbear_ed25519_host_key', 'a byte more', concat(unitFiles()['access/dropbear_ed25519_host_key'], Uint8Array.of(0))],
  ['access/dropbear_ed25519_host_key', 'another kind', unitFiles()['access/dropbear_ed25519_host_key'].map((byte, at) => (at === 4 ? byte ^ 1 : byte))],
  ['access/wlan-mac', 'no address', utf8('02:00:00:00:00\n')],
  ['stage/api.key', 'no key', utf8('02:00:00:00:00:01\n')],
]

describe('the access files', () => {
  test.each(BAD_UNIT)('%s with %s is refused', async (name, _, data) => {
    await refused(sealed(replaced(`unit/${name}`, data)), new RegExp(`unit/${name.replaceAll('.', '\\.')} is not a file that this installer makes`))
    expect(() => archiveTail(rules, expected.manifest, expected.signed, { ...expected.unit, [name]: data })).toThrow(/is not a file that this installer makes/)
  })

  test('are refused by the writer when too long', () => {
    const login = utf8(`-----BEGIN ${['OPENSSH', 'PRIVATE', 'KEY'].join(' ')}-----\n${`${'A'.repeat(64)}\n`.repeat(64)}-----END ${['OPENSSH', 'PRIVATE', 'KEY'].join(' ')}-----\n`)
    expect(login.length).toBeGreaterThan(4096)
    expect(() => archiveTail(rules, expected.manifest, expected.signed, { ...expected.unit, login })).toThrow(/unit\/login is not a file/)
  })

  test('may have a network name of 32 bytes', () => {
    const data = wifi((text) => text.replace(/ssid=.*/, `ssid=${'61'.repeat(32)}`))
    expect(() => archiveTail(rules, expected.manifest, expected.signed, { ...expected.unit, 'access/wpa_supplicant.conf': data })).not.toThrow()
  })
})

describe('the writer', () => {
  test('refuses what the check would refuse', () => {
    const { manifest, signed, unit } = expected
    expect(() => archiveTail(rules, { ...manifest, complete: false }, signed, unit)).toThrow('not complete')
    expect(() => archiveTail(rules, { ...manifest, parts: manifest.parts.slice(1) }, signed, unit)).toThrow('does not cover')
    expect(() => archiveTail(rules, manifest, { ...signed, signature: utf8('0'.repeat(128)) }, unit)).toThrow('not accepted')
    const huge = structuredClone(manifest)
    ;(huge.parts[0] as Manifest['parts'][number]).boot = 'x'.repeat(1048576)
    expect(() => archiveTail(rules, huge, signed, unit)).toThrow('too long')
  })
})

describe('a file that is sound by itself', () => {
  const differs = async (other: Made, message: RegExp) => {
    await check(other.file)
    await check(other.file, other.expected)
    await refused(other.file, message, expected)
  }

  test('but holds another piece', async () => {
    const backup = backupOf()
    const data = noise(backup.pieces.get(UBI)!.length, 1)
    backup.pieces.set(UBI, data)
    ;(backup.manifest.parts.find((entry) => entry.mtd === 7 && entry.index === 0) as Manifest['parts'][number]).sha256 = sha(data)
    await differs(writeArchive(backup), /backup\/manifest\.json is not the one/)
  })

  test('but holds another backup of another flash', async () => {
    await differs(writeArchive(backupOf(table(2))), /has another size than it should/)
  })

  test('but holds other places of read errors', async () => {
    const backup = backupOf()
    ;(backup.manifest.parts.at(-1) as Manifest['parts'][number]).ecc = [chunk]
    await differs(writeArchive(backup), /backup\/manifest\.json/)
  })

  test('but holds another release', async () => {
    await differs(writeArchive(backupOf(), signedRelease('0.1-test')), /release\.json is not the one/)
  })

  test('but holds the signature of another trusted key', async () => {
    const seed = new Uint8Array(32).fill(8)
    const both = { ...rules, releaseKeys: [...rules.releaseKeys, hex(ed25519.getPublicKey(seed))] }
    const other = writeArchive(backupOf(), signedRelease('0.0-test', 100, seed, both), unitFiles(), both)
    await checkArchive(both, bytesSource(other.file), other.expected)
    await expect(checkArchive(both, bytesSource(other.file), expected)).rejects.toMatchObject({ code: 'E_BACKUP', message: expect.stringMatching(/release\.sig is not the one/) })
  })

  test('but holds the same release description signed differently', async () => {
    const signature = signedRelease()
    signature.signed = { json: signature.signed.json, signature: signature.signed.signature.slice(0, -1) }
    await differs(writeArchive(backupOf(), signature), /release\.sig has another size/)
  })

  test.each(ACCESS_FILES)('but holds another %s', async (name) => {
    const unit = { ...unitFiles(), [name]: OTHER_UNIT[name] }
    expect(unit[name]).not.toEqual(expected.unit[name])
    await differs(writeArchive(backupOf(), signedRelease(), unit), new RegExp(`unit/${name.replaceAll('.', '\\.')} is not the one`))
  })
})

describe('a source that is not steady is refused', () => {
  const source = (change: (read: Source['read']) => Source['read']): Source => {
    const whole = bytesSource(file)
    return { size: whole.size, read: change(whole.read) }
  }
  const failing = (given: Source, message: RegExp) =>
    expect(checkArchive(rules, given, null)).rejects.toMatchObject({ code: 'E_BACKUP', message: expect.stringMatching(message) })

  test.each([['fewer', -1], ['more', 1]])('when it once gives %s bytes than asked for', async (_, by) => {
    let first = true
    await failing(source((read) => (offset, length) => {
      const asked = first ? length + by : length
      first = false
      return read(offset, asked)
    }), /another number of bytes/)
  })

  test('when its size changes', async () => {
    const whole = bytesSource(file)
    const given = {
      size: whole.size,
      async read(offset: number, length: number) {
        this.size = whole.size + 1
        return whole.read(offset, length)
      },
    }
    await failing(given, /changed while it was read/)
  })

  test('when it cannot be read', async () => {
    await failing(source(() => async () => {
      throw new Error('gone')
    }), /could not be read/)
  })

  test('when its size is wrong only while it is read', async () => {
    const whole = bytesSource(file)
    let reads = 0
    const given = {
      size: whole.size,
      async read(offset: number, length: number) {
        this.size = whole.size + (++reads === 1 ? 1 : 0)
        return whole.read(offset, length)
      },
    }
    await failing(given, /changed while it was read/)
  })

  test('when its size changes after the last read', async () => {
    const whole = bytesSource(file)
    const given = { size: whole.size, read: whole.read }
    await expect(checkArchive(rules, given, null, (done, total) => {
      if (done === total) given.size++
    })).rejects.toMatchObject({ code: 'E_BACKUP', message: expect.stringMatching(/changed while it was read/) })
  })

  test('also when an entry is opened later', async () => {
    const given = bytesSource(file)
    const found = await checkArchive(rules, given, null)
    given.size++
    await expect((found.open('unit/login') as Source).read(0, 10)).rejects.toMatchObject({ code: 'E_BACKUP' })
  })
})

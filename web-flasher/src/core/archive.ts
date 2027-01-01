import { ACCESS_FILES, type AccessFiles } from './access'
import { expectedParts, geometry, GEOMETRY_LIMIT, partPath, shapedManifest } from './backup'
import { concat, equal, hasher, hex, sha, text, unhex, utf8, type Bytes } from './bytes'
import type { Manifest } from './journal'
import { checkSshKey, normalMac, readApiKey } from './keys'
import type { plan } from './plan'
import { JSON_LIMIT, openRelease, ROLES, SIGNATURE_LIMIT, sizeOk, type Item, type Release } from './release'
import type { Source } from './store'
import { Stop } from './stop'

type Plan = typeof plan

export interface Signed {
  json: Bytes
  signature: Bytes
}

export interface Expected {
  manifest: Manifest
  signed: Signed
  unit: AccessFiles
}

export interface Entry {
  name: string
  size: number
  header: number
  data: number
}

export interface Layout {
  entries: Entry[]
  tail: number
}

export interface Checked {
  size: number
  sha256: string
  manifest: Manifest
  release: Release
  open(name: string): Source | null
}

const TAR = 512
const END = 2 * TAR
const BLOCK = 4194304
const MANIFEST_LIMIT = 1048576
const UNIT_LIMIT = 4096
const LIST = 'backup/manifest.json'
const SUMS = 'SHA256SUMS'
const PIECE = 'backup/mtd'
const HOST_KEY = unhex('0000000b7373682d6564323535313900000040')
const WIFI = /^ctrl_interface=DIR=\/run\/wpa_supplicant\nupdate_config=0\nnetwork=\{\nssid=(?:[0-9a-f]{2}){1,32}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=[0-9a-f]{64}\n\}\n$/
const MAC_LINE = /^(?:[0-9a-f]{2}:){5}[0-9a-f]{2}\n$/
const TOO_LONG = 'The list of the pieces is too long: too many places of the flash could not be read.'

const INFO = `OpenDot: záloha vašeho Echo

Tento soubor je záloha softwaru, který byl ve vašem Echo před touto instalací OpenDot.
Nikomu ho neposílejte a nikam ho nenahrávejte. Je v něm i heslo k vaší Wi-Fi,
sériové číslo a adresy vašeho Echo a klíče nového systému.

Bez tohoto souboru se k tomuto softwaru vrátit nedá, proto si ho nechte.
Stránka instalátoru OpenDot, která ho vytvořila, ho ale do Echa zatím vrátit neumí.
Jestli to umí její novější verze, zjistíte na stránce instalátoru.

Soubor neupravujte.
I bez stránky ho rozbalíte příkazem tar -xf, za který napíšete jméno tohoto souboru.
Rozbalené soubory pak zkontroluje příkaz shasum -a 256 -c SHA256SUMS spuštěný ve složce,
do které se rozbalily.


OpenDot: the backup of your Echo

This file is the backup of the software that was in your Echo before this installation of OpenDot.
Do not send it to anybody and do not upload it anywhere. It also holds the password
of your Wi-Fi, the serial number and addresses of your Echo and the keys of the new system.

Without this file there is no way back to that software, so keep it.
The page of the OpenDot installer that made it cannot write it back to the Echo yet.
Whether a newer version of the page can, you will find on the page of the installer.

Do not change the file.
Without the page, unpack it with tar -xf followed by the name of this file.
Then check the files with shasum -a 256 -c SHA256SUMS, run in the folder they were unpacked to.
`

const refuse = (message: string): never => {
  throw new Stop('E_BACKUP', message)
}

const padding = (size: number): number => (TAR - (size % TAR)) % TAR

const spared = (rules: Plan, length: number): number => length + (length / rules.limits.page) * rules.limits.oob

const sumLine = (sum: string, name: string): string => `${sum}  ${name}\n`

const header = (name: string, size: number): Bytes => {
  const out = new Uint8Array(TAR)
  const put = (at: number, value: string): void => out.set(utf8(value), at)
  const octal = (value: number, digits: number): string => value.toString(8).padStart(digits, '0')
  put(0, name)
  put(100, `${octal(0o600, 7)}\0`)
  put(108, `${octal(0, 7)}\0`)
  put(116, `${octal(0, 7)}\0`)
  put(124, `${octal(size, 11)}\0`)
  put(136, `${octal(0, 11)}\0`)
  put(148, '        ')
  put(156, '0')
  put(257, 'ustar\x0000')
  put(148, `${octal(out.reduce((sum, byte) => sum + byte, 0), 6)}\0 `)
  return out
}

export const frame = (name: string, size: number): { header: Bytes; padding: Bytes } => ({
  header: header(name, size),
  padding: new Uint8Array(padding(size)),
})

export const layout = (rules: Plan, mtds: Manifest['mtds'], release: Release, jsonBytes: number, signatureBytes: number): Layout => {
  const listed: [string, number][] = [
    ...expectedParts(mtds, rules).map((part): [string, number] => [partPath(part), spared(rules, part.length)]),
    ...ROLES.map((role): [string, number] => [`release/${role}`, (release.files.find((file) => file.role === role) as Item).bytes]),
    ['release.json', jsonBytes],
    ['release.sig', signatureBytes],
  ]
  let at = 0
  const entries = listed.map(([name, size]) => {
    const entry = { name, size, header: at, data: at + TAR }
    at = entry.data + size + padding(size)
    return entry
  })
  return { entries, tail: at }
}

export const manifestBytes = ({ version, mtds, parts, complete }: Manifest): Bytes =>
  utf8(`${JSON.stringify({
    version,
    mtds: mtds.map(({ index, size, erase, write, oob, name }) => ({ index, size, erase, write, oob, name })),
    parts: parts.map(({ mtd, index, offset, length, bytes, sha256, ecc, boot }) => ({ mtd, index, offset, length, bytes, sha256, ecc, boot })),
    complete,
  })}\n`)

const judgeManifest = (rules: Plan, data: Uint8Array): Manifest => {
  if (data.length > MANIFEST_LIMIT) refuse(TOO_LONG)
  let value: Partial<Manifest> | null = null
  try {
    value = JSON.parse(text(data)) as Partial<Manifest> | null
  } catch {
    value = null
  }
  if (!shapedManifest(value)) return refuse('The list of the pieces in the backup file is damaged.')
  if (!equal(data, manifestBytes(value))) refuse('The list of the pieces is not written the way this installer writes it.')
  if (!value.complete) refuse('The list of the pieces says that the backup is not complete.')
  try {
    geometry(value.mtds.map((mtd, index) => ({ ...mtd, flags: index === rules.device.ubiMtd ? '0x400' : '0x0' })), rules)
  } catch {
    refuse('The backup file describes a flash that this installer does not know.')
  }
  const wanted = expectedParts(value.mtds, rules)
  const covers = value.parts.length === wanted.length && value.parts.every((part, i) => {
    const want = wanted[i] as (typeof wanted)[number]
    return part.mtd === want.mtd && part.index === want.index && part.offset === want.offset && part.length === want.length &&
      part.bytes === spared(rules, want.length)
  })
  if (!covers) refuse('The list of the pieces does not cover the whole flash.')
  const placed = value.parts.every(({ ecc, offset, length }) =>
    ecc.every((at, i) => at % rules.limits.page === 0 && at >= offset && at < offset + length && (i === 0 || at > (ecc[i - 1] as number))),
  )
  if (!placed) refuse('The list of the pieces gives impossible places of read errors.')
  return value
}

const openSigned = (rules: Plan, { json, signature }: Signed): Release => {
  try {
    return openRelease(rules, json, signature)
  } catch (error) {
    return refuse(`The release inside the backup file was not accepted. ${error instanceof Stop ? error.message : ''}`.trim())
  }
}

const UNIT_SHAPES: Record<keyof AccessFiles, (data: Bytes) => boolean> = {
  login: (data) => /^-----BEGIN (OPENSSH PRIVATE KEY)-----\n(?:[A-Za-z0-9+/=]{1,64}\n)+-----END \1-----\n$/.test(text(data)),
  'host.pub': (data) => checkSshKey(data, 'host.pub') !== '',
  'access/wpa_supplicant.conf': (data) => WIFI.test(text(data)),
  'access/authorized_keys': (data) => checkSshKey(data, 'authorized_keys') !== '',
  'access/dropbear_ed25519_host_key': (data) => data.length === 83 && equal(data.subarray(0, HOST_KEY.length), HOST_KEY),
  'access/wlan-mac': (data) => MAC_LINE.test(text(data)) && normalMac(text(data)) !== '',
  'stage/api.key': (data) => readApiKey(data).key !== '',
}

const checkUnit = (name: keyof AccessFiles, data: Bytes): void => {
  let sound = false
  try {
    sound = data.length <= UNIT_LIMIT && UNIT_SHAPES[name](data)
  } catch {
    sound = false
  }
  if (!sound) refuse(`unit/${name} is not a file that this installer makes.`)
}

export const archiveTail = (rules: Plan, manifest: Manifest, signed: Signed, unit: AccessFiles): Bytes => {
  const list = manifestBytes(manifest)
  const { parts } = judgeManifest(rules, list)
  const release = openSigned(rules, signed)
  for (const name of ACCESS_FILES) checkUnit(name, unit[name])
  const members: [string, Bytes][] = [
    ...ACCESS_FILES.map((name): [string, Bytes] => [`unit/${name}`, unit[name]]),
    [LIST, list],
    ['INFO.txt', utf8(INFO)],
  ]
  const sums = [
    ...parts.map((part) => sumLine(part.sha256, partPath(part))),
    ...ROLES.map((role) => sumLine((release.files.find((file) => file.role === role) as Item).sha256, `release/${role}`)),
    sumLine(sha(signed.json), 'release.json'),
    sumLine(sha(signed.signature), 'release.sig'),
    ...members.map(([name, data]) => sumLine(sha(data), name)),
  ].join('')
  members.push([SUMS, utf8(sums)])
  const framed = members.flatMap(([name, data]) => {
    const around = frame(name, data.length)
    return [around.header, data, around.padding]
  })
  return concat(...framed, new Uint8Array(END))
}

const strictly = (source: Source): Source => {
  const { size } = source
  return {
    size,
    read: async (offset, length) => {
      let data: Bytes
      try {
        data = new Uint8Array(await source.read(offset, length))
      } catch {
        return refuse('The backup file could not be read.')
      }
      if (source.size !== size) refuse('The backup file changed while it was read.')
      if (data.length !== length) refuse('The backup file gave another number of bytes than was asked for.')
      return data
    },
  }
}

const forward = (source: Source, progress?: (done: number, total: number) => void) => {
  const whole = hasher()
  let block: Bytes = new Uint8Array(0)
  let used = 0
  let fetched = 0
  const take = async (length: number, sink: (piece: Bytes) => void): Promise<void> => {
    for (let left = length; left > 0; ) {
      if (used === block.length) {
        if (fetched === source.size) refuse('The backup file is cut off.')
        block = await source.read(fetched, Math.min(BLOCK, source.size - fetched))
        whole.update(block)
        fetched += block.length
        used = 0
        progress?.(fetched, source.size)
      }
      const piece = block.subarray(used, used + Math.min(left, block.length - used))
      used += piece.length
      left -= piece.length
      sink(piece)
    }
  }
  return {
    take,
    at: (): number => fetched - block.length + used,
    digest: (): string => hex(whole.digest()),
  }
}

export const checkArchive = async (
  rules: Plan,
  source: Source,
  expected: Expected | null,
  progress?: (done: number, total: number) => void,
): Promise<Checked> => {
  const taken = expected && {
    list: manifestBytes(expected.manifest),
    json: new Uint8Array(expected.signed.json),
    signature: new Uint8Array(expected.signed.signature),
    unit: Object.fromEntries(ACCESS_FILES.map((name) => [name, new Uint8Array(expected.unit[name])])) as AccessFiles,
  }
  const known = new Map<string, number>()
  if (expected && taken) {
    const release = openSigned(rules, taken)
    for (const { name, size } of layout(rules, expected.manifest.mtds, release, taken.json.length, taken.signature.length).entries) known.set(name, size)
    for (const name of ACCESS_FILES) known.set(`unit/${name}`, taken.unit[name].length)
    known.set(LIST, taken.list.length)
  }

  const file = strictly(source)
  const stream = forward(file, progress)

  const bytes = async (length: number): Promise<Bytes> => {
    const out = new Uint8Array(length)
    let at = 0
    await stream.take(length, (piece) => {
      out.set(piece, at)
      at += piece.length
    })
    return out
  }

  const nextHeader = async (): Promise<{ name: string; size: number } | null> => {
    const block = await bytes(TAR)
    if (block.every((byte) => byte === 0)) return null
    const name = String.fromCharCode(...block.subarray(0, 100)).split('\0')[0] as string
    const size = parseInt(String.fromCharCode(...block.subarray(124, 135)), 8)
    if (!equal(block, header(name, size))) refuse('The backup file holds an entry header that this installer does not write.')
    return { name, size }
  }

  const found = new Map<string, { data: number; size: number; sha256: string }>()
  let listed = ''
  let head = await nextHeader()

  const member = async (name: string, fits: (size: number) => boolean, keep = false, label = name) => {
    if (!head) return refuse(`The backup file ends before ${label}.`)
    if (head.name !== name) refuse(`The backup file holds something else where ${label} belongs.`)
    const { size } = head
    const wanted = known.get(name)
    if (wanted === undefined ? !fits(size) : size !== wanted) refuse(`${label} has another size than it should.`)
    const data = stream.at()
    const kept = new Uint8Array(keep ? size : 0)
    const hash = hasher()
    let at = 0
    await stream.take(size, (piece) => {
      hash.update(piece)
      if (keep) kept.set(piece, at)
      at += piece.length
    })
    await stream.take(padding(size), (piece) => {
      if (piece.some((byte) => byte !== 0)) refuse(`${label}: the space behind it is not empty.`)
    })
    const sha256 = hex(hash.digest())
    found.set(name, { data, size, sha256 })
    listed += sumLine(sha256, name)
    head = await nextHeader()
    return { size, sha256, kept }
  }

  const small = (limit: number) => (size: number): boolean => size <= limit
  const same = (name: string, got: Uint8Array, wanted: Uint8Array): void => {
    if (!equal(got, wanted)) refuse(`${name} is not the one that this page has for this Echo.`)
  }

  const pieces: { name: string; size: number; sha256: string }[] = []
  const most = Math.ceil(GEOMETRY_LIMIT / rules.limits.nandChunk) + rules.device.mtdCount
  while (head?.name.startsWith(PIECE)) {
    const { name } = head
    if (pieces.length === most) refuse('The backup file holds too many pieces.')
    const { size, sha256 } = await member(name, small(spared(rules, rules.limits.nandChunk)), false, `Piece ${pieces.length + 1}`)
    pieces.push({ name, size, sha256 })
  }

  for (const role of ROLES) await member(`release/${role}`, (size) => sizeOk(rules, { role, bytes: size }))
  const signed: Signed = {
    json: (await member('release.json', small(JSON_LIMIT), true)).kept,
    signature: (await member('release.sig', small(SIGNATURE_LIMIT), true)).kept,
  }
  if (taken) {
    same('release.json', signed.json, taken.json)
    same('release.sig', signed.signature, taken.signature)
  }
  const release = openSigned(rules, signed)
  for (const { role, bytes: size, sha256 } of release.files) {
    const got = found.get(`release/${role}`)
    if (got?.size !== size || got.sha256 !== sha256) refuse(`release/${role} is not the file of the signed release.`)
  }

  for (const name of ACCESS_FILES) {
    const { kept } = await member(`unit/${name}`, small(UNIT_LIMIT), true)
    if (taken) same(`unit/${name}`, kept, taken.unit[name])
    checkUnit(name, kept)
  }

  const list = (await member(LIST, (size) => size <= MANIFEST_LIMIT || refuse(TOO_LONG), true)).kept
  if (taken) same(LIST, list, taken.list)
  const manifest = judgeManifest(rules, list)
  if (pieces.length !== manifest.parts.length) refuse('The pieces in the backup file are not the ones of its list.')
  for (const [i, part] of manifest.parts.entries()) {
    const piece = pieces[i] as (typeof pieces)[number]
    if (piece.name !== partPath(part) || piece.size !== part.bytes) refuse('The pieces in the backup file are not the ones of its list.')
    if (piece.sha256 !== part.sha256) refuse(`${partPath(part)} is damaged: it does not match its checksum.`)
  }

  const notes = utf8(INFO)
  const info = (await member('INFO.txt', (size) => size === notes.length, true)).kept
  if (!equal(info, notes)) refuse('INFO.txt is not the one that this installer writes.')
  const sums = utf8(listed)
  const { kept } = await member(SUMS, (size) => size === sums.length, true)
  if (!equal(kept, sums)) refuse('SHA256SUMS does not list exactly what the backup file holds.')

  if (head) refuse('The backup file holds more than it should.')
  if ((await bytes(TAR)).some((byte) => byte !== 0)) refuse('The end of the backup file is damaged.')
  if (stream.at() !== file.size) refuse('The backup file is longer than it should be.')

  const sha256 = stream.digest()
  if (source.size !== file.size) refuse('The backup file changed while it was read.')

  return {
    size: file.size,
    sha256,
    manifest,
    release,
    open: (name) => {
      const entry = found.get(name)
      if (!entry) return null
      return {
        size: entry.size,
        read: async (offset, length) => {
          if (!Number.isSafeInteger(offset) || !Number.isSafeInteger(length) || offset < 0 || length < 0 || offset + length > entry.size) {
            refuse('A range that is not inside the entry was asked for.')
          }
          return file.read(entry.data + offset, length)
        },
      }
    },
  }
}

import { ed25519 } from '@noble/curves/ed25519.js'
import { RamImage } from './bl2usb'
import { concat, text, unbase64, unhex, utf8, type Bytes } from './bytes'
import { FIT, PACKAGE_FILES, SYSTEM, versionOk } from './package'
import { capacity, type plan } from './plan'
import { Stop } from './stop'

const CONTEXT = 'opendot release 1\0'
export const JSON_LIMIT = 16384
export const SIGNATURE_LIMIT = 129
const RAM_UBOOT_LIMIT = 2 * 1024 * 1024
const SUMS_LIMIT = 1024 * 1024
const APPROVED_LIMIT = 16384
const SMALL_LIMIT = 65536
const MANIFEST_LIMIT = 4096
const OWN_ROLES = ['ram-uboot', 'flasher', 'uboot_a', 'uboot_b', 'sums', 'approved', 'reboot-arg']
export const ROLES = [...OWN_ROLES, ...PACKAGE_FILES]

type Plan = typeof plan

export interface Item {
  role: string
  name: string
  bytes: number
  sha256: string
}

export interface Release {
  name: string
  serial: number
  files: Item[]
}

export interface Bundled {
  json: string
  signature: string
  ramUboot: string
}

const refuse = (message: string): never => {
  throw new Stop('E_RELEASE', message)
}

const shaped = (value: unknown, keys: string[]): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value) && Object.keys(value).length === keys.length && keys.every((key) => Object.hasOwn(value, key))

const isHex = (value: unknown, length: number): value is string => typeof value === 'string' && value.length === length && /^[0-9a-f]+$/.test(value)

const fileNameOk = (name: string): boolean => /^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/.test(name) && !name.includes('..')

export const sizeOk = (rules: Plan, item: Pick<Item, 'role' | 'bytes'>): boolean => {
  if (item.role === 'uboot_a' || item.role === 'uboot_b') return item.bytes === capacity(item.role)
  const limit =
    item.role === 'ram-uboot'
      ? RAM_UBOOT_LIMIT
      : item.role === 'flasher'
        ? rules.limits.maxFit
        : item.role === 'sums'
          ? SUMS_LIMIT
          : item.role === 'approved'
            ? APPROVED_LIMIT
            : item.role === 'reboot-arg' || item.role === 'ORIGIN'
              ? SMALL_LIMIT
              : item.role === 'system-cannoli-base.manifest'
                ? MANIFEST_LIMIT
                : item.role === FIT
                  ? Math.min(rules.limits.maxBootFit, capacity('boot_a'))
                  : capacity('system_a')
  return item.bytes >= 1 && item.bytes <= limit
}

const signedBy = (rules: Plan, json: Uint8Array, signature: Uint8Array): boolean => {
  const line = new TextDecoder().decode(signature).replace(/\n$/, '')
  if (!isHex(line, 128)) return false
  const message = concat(utf8(CONTEXT), json)
  return rules.releaseKeys.some((key) => {
    try {
      return ed25519.verify(unhex(line), message, unhex(key), { zip215: false })
    } catch {
      return false
    }
  })
}

const readFiles = (rules: Plan, value: unknown): Item[] => {
  if (!Array.isArray(value)) return refuse('The release description has another format.')
  const wanted = new Set(ROLES)
  const roles = new Set<string>()
  const names = new Set<string>()
  for (const item of value as unknown[]) {
    if (!shaped(item, ['role', 'name', 'bytes', 'sha256']) || typeof item.role !== 'string' || typeof item.name !== 'string' || !Number.isSafeInteger(item.bytes)) {
      return refuse('The release description has another format.')
    }
    const file = item as unknown as Item
    if (!wanted.has(file.role)) refuse('The release lists a file that this installer does not know.')
    if (roles.has(file.role)) refuse('The release lists a file twice.')
    roles.add(file.role)
    if (!fileNameOk(file.name) || names.has(file.name.toLowerCase())) refuse('The release holds a bad or repeated file name.')
    names.add(file.name.toLowerCase())
    if (!isHex(file.sha256, 64)) refuse('The release holds a bad SHA-256.')
    if (!sizeOk(rules, file)) refuse(`The release gives ${file.role} a size that does not fit.`)
  }
  if (roles.size !== wanted.size) refuse('The release does not list every file that is needed.')
  return value as Item[]
}

export const openRelease = (rules: Plan, json: Uint8Array, signature: Uint8Array): Release => {
  if (rules.releaseKeys.length === 0) refuse('There is no official OpenDot release for this installer yet. Nothing can be installed.')
  if (json.length > JSON_LIMIT || signature.length > SIGNATURE_LIMIT) refuse('The release description is too long.')
  if (!signedBy(rules, json, signature)) refuse('The release is not signed by a key that this installer trusts.')
  let document: unknown
  try {
    document = JSON.parse(text(json))
  } catch {
    refuse('The release description has another format.')
  }
  if (!shaped(document, ['version', 'product', 'name', 'serial', 'files', 'approver', 'checked'])) return refuse('The release description has another format.')
  if (document.version !== 1) refuse('The release description has another version.')
  if (document.product !== 'cannoli') refuse('This release is for another product.')
  const { name, serial, approver, checked } = document
  if (typeof name !== 'string' || !versionOk(name)) return refuse('The release has a bad name.')
  if (typeof serial !== 'number' || !Number.isSafeInteger(serial) || serial < 1 || serial > 0xffffffff || serial < rules.releaseSerial) {
    return refuse('This release is older than this installer accepts.')
  }
  if (!isHex(approver, 64)) refuse('The release has a bad approver key.')
  const files = readFiles(rules, document.files)
  if (!shaped(checked, ['uboot_a', 'uboot_b', 'system'])) return refuse('The release description has another format.')
  const same = (role: string, sum: unknown): boolean => files.some((item) => item.role === role && item.sha256 === sum)
  if (!same('uboot_a', checked.uboot_a) || !same('uboot_b', checked.uboot_b) || !same(SYSTEM, checked.system)) {
    refuse('The release was checked with other files than the ones it lists.')
  }
  return { name, serial, files }
}

export type Offer = { kind: 'none' } | { kind: 'refused'; code: string; text: string } | { kind: 'ready'; name: string; image: RamImage }

export const offer = (rules: Plan, bundled: Bundled | null): Offer => {
  if (rules.releaseKeys.length === 0 || bundled === null) return { kind: 'none' }
  try {
    const release = openRelease(rules, utf8(bundled.json), utf8(bundled.signature))
    const item = release.files.find((file) => file.role === 'ram-uboot') as Item
    let data: Bytes
    try {
      data = unbase64(bundled.ramUboot)
    } catch {
      return refuse('The image of the release cannot be read.')
    }
    if (data.length !== item.bytes) refuse('The image of the release has another size than the release says.')
    return { kind: 'ready', name: release.name, image: RamImage.of(data, item.sha256) }
  } catch (error) {
    const stop = error instanceof Stop ? error : new Stop('E_RELEASE', 'The release could not be read.')
    return { kind: 'refused', code: stop.code, text: stop.message }
  }
}

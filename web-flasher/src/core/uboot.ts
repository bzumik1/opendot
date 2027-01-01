import { md5, sha1 } from '@noble/hashes/legacy.js'
import { crc32, equal, hex, sha, utf8, view, type Bytes } from './bytes'
import { antiRollback, everyConfigurationDeclares, isFit, strictTree, type FdtField } from './fdt'
import { capacity, plan, type Slot } from './plan'
import { Stop } from './stop'

export interface Stamp {
  slot: Slot
  sequence: number
  label: string
  id: string
  ranges: [number, number][]
}

const KERNEL = '/images/kernel-1'
const CONFIGURATION = '/configurations/conf-1'
const VERSION = 'anti-rollback-version'
const MAGIC = utf8('OpenDot U-Boot 1')
const LOAD = 0x44e00000
const LOADER_LIMIT = 921600
const HASH = ['algo', 'value']
const SHAPE: Record<string, string[]> = {
  '/': ['timestamp', 'description', '#address-cells'],
  '/images': [],
  [KERNEL]: ['description', 'data', 'type', 'arch', 'os', 'compression', 'load', 'entry'],
  '/configurations': ['default'],
  [CONFIGURATION]: ['description', 'kernel', VERSION],
}
const VALUES: [string, string, string][] = [
  ['/configurations', 'default', hex(utf8('conf-1\0'))],
  [CONFIGURATION, 'kernel', hex(utf8('kernel-1\0'))],
  [KERNEL, 'arch', hex(utf8('arm64\0'))],
  [KERNEL, 'compression', hex(utf8('none\0'))],
  [KERNEL, 'load', '44e00000'],
  [KERNEL, 'entry', '44e00000'],
]

type Tree = Map<string, Map<string, FdtField>>

const refuse = (message: string): never => {
  throw new Stop('E_PACKAGE', message)
}

const damaged = (detail: string): never => refuse(`The U-Boot file is damaged: ${detail}.`)

const invalid = (detail: string): never => refuse(`The stamp of the U-Boot file is not valid: ${detail}.`)

const field = (tree: Tree, path: string, name: string): Uint8Array | null => tree.get(path)?.get(name)?.value ?? null

const digests: Record<string, (data: Uint8Array) => string> = {
  'sha256\0': sha,
  'sha1\0': (data) => hex(sha1(data)),
  'md5\0': (data) => hex(md5(data)),
  'crc32\0': (data) => crc32(data).toString(16).padStart(8, '0'),
}

const checkHashes = (tree: Tree): [number, number][] => {
  const ranges: [number, number][] = []
  for (const [path, fields] of tree) {
    const image = /^(\/images\/[^]*)\/hash[^/]*$/.exec(path)?.[1]
    if (image === undefined) continue
    const data = field(tree, image, 'data')
    const [algo, value] = [fields.get('algo'), fields.get('value')]
    if (!data || !algo || !value) return damaged('a hash in it is not complete')
    const name = String.fromCharCode(...algo.value.subarray(0, 16))
    const digest = Object.hasOwn(digests, name) ? digests[name] : undefined
    if (!digest) return damaged('a hash of an unknown kind is in it')
    if (digest(data) !== hex(value.value)) damaged('a hash in it is wrong')
    ranges.push([value.at, value.value.length])
  }
  return ranges
}

const placesOf = (data: Bytes): number[] => {
  const places: number[] = []
  for (let at = data.indexOf(MAGIC[0] as number); at >= 0; at = data.indexOf(MAGIC[0] as number, at + 1)) {
    if (MAGIC.every((byte, i) => data[at + i] === byte)) places.push(at)
  }
  return places
}

const checkShape = (tree: Tree, ranges: [number, number][]): FdtField => {
  for (const [path, fields] of tree) {
    const hash = path.startsWith(`${KERNEL}/hash`) && !path.slice(KERNEL.length + 1).includes('/')
    const allowed = hash ? HASH : Object.hasOwn(SHAPE, path) ? SHAPE[path] : undefined
    if (!allowed) return invalid('the file has a foreign part')
    if ([...fields.keys()].some((name) => !allowed.includes(name))) invalid('the file has a foreign property')
    if (hash && hex(fields.get('algo')?.value ?? new Uint8Array()) === hex(utf8('md5\0'))) invalid('the file has another kind of hash')
  }
  for (const [path, name, value] of VALUES) {
    if (hex(field(tree, path, name) ?? new Uint8Array()) !== value) invalid('the file has a wrong property')
  }
  if (ranges.length === 0) invalid('the file has no hash of the loader')
  const loader = tree.get(KERNEL)?.get('data')
  if (!loader) return invalid('the file has no loader')
  const { value } = loader
  if (value.length > LOADER_LIMIT) invalid('the loader is too long')
  if (value.length < 72 || hex(value.subarray(56, 60)) !== '41524d64' || view(value).getBigUint64(64, true) !== BigInt(LOAD)) {
    invalid('the loader is not an ARM64 image')
  }
  const branch = view(value).getUint32(0, true)
  const jump = (branch & 0xffffff) * 4
  if (branch >>> 24 !== 0x14 || jump < 72 || jump >= value.length) invalid('the loader does not begin with a branch into itself')
  return loader
}

const readStamp = (data: Bytes, tree: Tree, hashes: [number, number][]): Stamp | null => {
  const places = placesOf(data)
  if (places.length === 0) return null
  const { at: start, value: loader } = checkShape(tree, hashes)
  if (places.length > 1) invalid('it is there more than once')
  const place = places[0] as number
  const at = place - start
  if (at < 0 || at + 64 > loader.length) invalid('it is outside the loader')
  const sequence = view(loader).getUint32(at + 16, true)
  if (sequence === 0) invalid('it has no sequence')
  const slot = String.fromCharCode(loader[at + 20] as number)
  if (slot !== 'a' && slot !== 'b') return invalid('it has no slot')
  const label = /^([A-Za-z0-9._-]+)\0*$/.exec(String.fromCharCode(...loader.subarray(at + 21, at + 32)))?.[1]
  if (label === undefined) return invalid('it has a damaged label')
  const blank = Uint8Array.from(loader)
  blank.fill(0, at + 32, at + 64)
  const id = hex(loader.subarray(at + 32, at + 64))
  if (sha(blank) !== id) invalid('the id does not belong to the loader')
  return { slot, sequence, label, id, ranges: [[place + 20, 1], [place + 32, 32], ...hashes] }
}

export const inspectUboot = (data: Bytes): Stamp | null => {
  const size = capacity('uboot_a')
  if (data.length !== size) refuse(`The U-Boot file must have exactly ${size} bytes.`)
  if (!isFit(data)) refuse('The U-Boot file is not a FIT.')
  let versions: number[] = []
  let everywhere = false
  let tree: Tree = new Map()
  try {
    versions = antiRollback(data)
    everywhere = everyConfigurationDeclares(data)
    tree = strictTree(data)
  } catch (error) {
    damaged(error instanceof Error ? error.message : 'it cannot be read')
  }
  if (!everywhere || versions.some((version) => version !== plan.antiRollbackVersion)) {
    refuse(`The U-Boot file must carry anti-rollback version ${plan.antiRollbackVersion} in every configuration and no other. A higher one would burn a fuse.`)
  }
  return readStamp(data, tree, checkHashes(tree))
}

export const inspectSingle = (data: Bytes): void => {
  if (inspectUboot(data)) {
    refuse('This U-Boot file is one half of a stamped pair, made for one of the two copies. Choose both files of the pair instead.')
  }
}

const masked = (data: Bytes, ranges: [number, number][]): Bytes => {
  const copy = Uint8Array.from(data)
  for (const [at, length] of ranges) copy.fill(0, at, at + length)
  return copy
}

export const inspectPair = (first: Bytes, second: Bytes): { a: Stamp; b: Stamp } => {
  const half = (data: Bytes, slot: Slot): Stamp => {
    const found = inspectUboot(data)
    const name = `The U-Boot file for copy ${slot.toUpperCase()}`
    if (!found) return refuse(`${name} has no stamp. A pair needs two stamped files.`)
    if (found.slot !== slot) refuse(`${name} is stamped for copy ${found.slot.toUpperCase()}.`)
    return found
  }
  const [a, b] = [half(first, 'a'), half(second, 'b')]
  if (a.sequence !== b.sequence || a.label !== b.label) refuse('The two U-Boot files are different builds, so they are no pair.')
  if (JSON.stringify(a.ranges) !== JSON.stringify(b.ranges) || !equal(masked(first, a.ranges), masked(second, b.ranges))) {
    refuse('The two U-Boot files differ in more than their stamp, so they are no pair.')
  }
  return { a, b }
}

export const inspectNewPair = (first: Bytes, second: Bytes): { a: Stamp; b: Stamp } => {
  const pair = inspectPair(first, second)
  for (const data of [first, second]) {
    const os = field(strictTree(data), KERNEL, 'os')
    if (!os || !equal(os, utf8('linux\0'))) refuse('The U-Boot files do not name linux as their system, so they are no new release.')
  }
  return pair
}

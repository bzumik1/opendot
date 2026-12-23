import { ed25519 } from '@noble/curves/ed25519.js'
import { concat, hex, text, unhex, utf8, type Bytes } from './bytes'
import { antiRollback, everyConfigurationDeclares, fdtHeader, isFit, properties } from './fdt'
import { capacity, plan } from './plan'
import { squashfsLength } from './record'
import { digestSource, load, readAll, type Digest, type Store } from './store'
import { Stop } from './stop'

export const PACKAGE_FILES = [
  'ORIGIN',
  'cannoli-612-Image',
  'cannoli-612.itb',
  'mt8519-amazon-cannoli-ro.dtb',
  'system-cannoli-base.manifest',
  'system-cannoli-base.sqfs',
]
export const FIT = 'cannoli-612.itb'
export const SYSTEM = 'system-cannoli-base.sqfs'
const CONTEXT = 'opendot approved builds 1\0'

const refuse = (message: string): never => {
  throw new Stop('E_PACKAGE', message)
}

export const versionOk = (name: string): boolean =>
  /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(name) && !name.includes('--') && !name.includes('..')

export const parseSums = (list: string): Map<string, Map<string, string>> => {
  const versions = new Map<string, Map<string, string>>()
  if (!list.endsWith('\n')) refuse('SHA256SUMS does not end with a newline.')
  for (const line of list.slice(0, -1).split('\n')) {
    const match = /^([0-9a-f]{64}) {2}(?:\.\/)?([^/]+)\/([^/]+)$/.exec(line)
    if (!match) return refuse('SHA256SUMS holds a line that this release format does not have.')
    const [, sum, version, file] = match as unknown as [string, string, string, string]
    if (!versionOk(version) || !PACKAGE_FILES.includes(file)) refuse('SHA256SUMS names an unexpected file.')
    const files = versions.get(version) ?? new Map<string, string>()
    if (files.has(file)) refuse('SHA256SUMS names a file twice.')
    files.set(file, sum)
    versions.set(version, files)
  }
  for (const [version, files] of versions) {
    if (files.size !== PACKAGE_FILES.length) refuse(`SHA256SUMS does not list every file of ${version}.`)
  }
  return versions
}

export interface Build {
  version: string
  fit: Digest
  system: Digest
}

export const bootFits = (image: Bytes): boolean => {
  if (image.length === capacity('uboot_a')) return false
  try {
    fdtHeader(image)
    properties(image)
    return true
  } catch {
    return false
  }
}

export const checkVersion = async (
  store: Store,
  version: string,
  sums: Map<string, Map<string, string>>,
  slot: 'a' | 'b',
  progress?: (done: number) => void,
): Promise<Build> => {
  const files = sums.get(version)
  if (!files) return refuse(`The package has no version ${version}.`)
  const digests = new Map<string, Digest>()
  let done = 0
  for (const [file, sum] of files) {
    const source = await store.open(`package/${version}/${file}`)
    if (!source) return refuse(`${version}/${file} is missing.`)
    if (source.size > capacity(`system_${slot}`)) refuse(`${version}/${file} is larger than its slot.`)
    const room = file === FIT ? capacity(`boot_${slot}`) : file === SYSTEM ? capacity(`system_${slot}`) : 0
    const before = done
    const digest = await digestSource(source, room, (part) => progress?.(before + part))
    done += source.size
    if (digest.sha256 !== sum) refuse(`${version}/${file} does not match SHA256SUMS. Download it again.`)
    digests.set(file, digest)
  }
  const fit = digests.get(FIT) as Digest
  const system = digests.get(SYSTEM) as Digest
  if (fit.bytes > plan.limits.maxBootFit) refuse(`The boot image of ${version} is too large.`)
  const image = await load(store, `package/${version}/${FIT}`)
  if (!bootFits(image)) refuse(`The boot image of ${version} is damaged or not a FIT.`)
  const root = await store.open(`package/${version}/${SYSTEM}`)
  if (!root || root.size < 96 || squashfsLength(await root.read(0, 96)) !== root.size) {
    refuse(`The system image of ${version} is cut off or has data behind it.`)
  }
  const manifest = text(await load(store, `package/${version}/system-cannoli-base.manifest`, 4096))
  if (manifest !== `format 1\nslot-policy uboot\nbytes ${system.bytes}\nsha256 ${system.sha256}\n`) {
    refuse(`The manifest of ${version} describes another system image, or a build that this layout cannot start.`)
  }
  const origin = text(await load(store, `package/${version}/ORIGIN`, 65536))
  const commits = origin.split('\n').filter((line) => line.startsWith('commit '))
  if (commits.length !== 1 || !/^commit [0-9a-f]{40}$/.test(commits[0] as string)) {
    refuse(`ORIGIN of ${version} does not name one commit.`)
  }
  return { version, fit, system }
}

export const inspectUboot = (data: Bytes): void => {
  const size = capacity('uboot_a')
  if (data.length !== size) refuse(`The U-Boot file must have exactly ${size} bytes.`)
  if (!isFit(data)) refuse('The U-Boot file is not a FIT.')
  let versions: number[] = []
  let everywhere = false
  try {
    versions = antiRollback(data)
    everywhere = everyConfigurationDeclares(data)
  } catch {
    refuse('The U-Boot file is damaged.')
  }
  if (!everywhere || versions.some((version) => version !== plan.antiRollbackVersion)) {
    refuse(`The U-Boot file must carry anti-rollback version ${plan.antiRollbackVersion} in every configuration and no other. A higher one would burn a fuse.`)
  }
}

const STAMP = utf8('OpenDot U-Boot 1')

export const stamped = (data: Bytes): boolean => {
  for (let at = data.indexOf(STAMP[0] as number); at >= 0; at = data.indexOf(STAMP[0] as number, at + 1)) {
    if (!STAMP.every((byte, i) => data[at + i] === byte)) continue
    if (data[at + 20] !== 0 || data.subarray(at + 32, at + 64).some((byte) => byte !== 0)) return true
  }
  return false
}

export const checkContainer = async (store: Store, path: string, sum: string): Promise<Digest> => {
  const source = await store.open(path)
  if (!source) return refuse('The U-Boot file is missing.')
  const size = capacity('uboot_a')
  if (source.size !== size) refuse(`The U-Boot file must have exactly ${size} bytes.`)
  const digest = await digestSource(source, size)
  if (!/^[0-9a-f]{64}$/.test(sum) || digest.sha256 !== sum) {
    refuse('The U-Boot file does not have the SHA-256 that you entered.')
  }
  if (plan.knownUboot.includes(digest.sha256)) refuse('This is the U-Boot that the Echo already has.')
  const data = await readAll(source)
  inspectUboot(data)
  if (stamped(data)) {
    refuse('This U-Boot file is stamped for one of the two copies. This tool writes one file to both, so it takes only a file without a stamp.')
  }
  return digest
}

export interface Approved {
  sequence: string
  builds: Map<string, { fitBytes: number; fitSha: string; systemBytes: number; systemSha: string }>
}

export const openApproved = (data: Uint8Array, approver: string): Approved => {
  if (data.length > 16384) refuse('The list of approved builds is too long.')
  let list = ''
  try {
    list = text(data)
  } catch {
    refuse('The list of approved builds is not text.')
  }
  const match = /^([\s\S]*\n)signature ([0-9a-f]{128})\n$/.exec(list)
  if (!match) return refuse('The list of approved builds has no signature.')
  const [, body, signature] = match as unknown as [string, string, string]
  let valid = false
  try {
    valid = ed25519.verify(unhex(signature), concat(utf8(CONTEXT), utf8(body)), unhex(approver), { zip215: false })
  } catch {
    valid = false
  }
  if (!valid) refuse('The list of approved builds is not signed by this approver key.')
  const lines = body.slice(0, -1).split('\n')
  if (lines[0] !== 'opendot-ota-approved 2') refuse('The list of approved builds has another format.')
  const sequence = /^sequence ([1-9][0-9]{0,18})$/.exec(lines[1] ?? '')?.[1]
  if (!sequence) return refuse('The list of approved builds has no sequence.')
  const builds: Approved['builds'] = new Map()
  for (const line of lines.slice(2)) {
    const build = /^build (\S+) ([1-9][0-9]{0,9}) ([0-9a-f]{64}) ([1-9][0-9]{0,9}) ([0-9a-f]{64})$/.exec(line)
    if (!build || !versionOk(build[1] as string) || builds.has(build[1] as string)) {
      return refuse('The list of approved builds holds a bad line.')
    }
    builds.set(build[1] as string, {
      fitBytes: Number(build[2]),
      fitSha: build[3] as string,
      systemBytes: Number(build[4]),
      systemSha: build[5] as string,
    })
  }
  return { sequence, builds }
}

export const checkApproved = (approved: Approved, builds: Build[]): void => {
  for (const build of builds) {
    const entry = approved.builds.get(build.version)
    if (
      !entry || entry.fitBytes !== build.fit.bytes || entry.fitSha !== build.fit.sha256 ||
      entry.systemBytes !== build.system.bytes || entry.systemSha !== build.system.sha256
    ) {
      refuse(`${build.version} is not in the list of approved builds with exactly these files.`)
    }
  }
}

export const approvedText = (sequence: number, builds: Build[], seed: Uint8Array): string => {
  const body = `opendot-ota-approved 2\nsequence ${sequence}\n${builds
    .map((b) => `build ${b.version} ${b.fit.bytes} ${b.fit.sha256} ${b.system.bytes} ${b.system.sha256}\n`)
    .join('')}`
  return `${body}signature ${hex(ed25519.sign(concat(utf8(CONTEXT), utf8(body)), seed))}\n`
}

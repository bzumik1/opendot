import { expectedParts, partPath } from '../src/core/backup'
import { concat, crcRaw, padded, sha, utf8, view, type Bytes } from '../src/core/bytes'
import type { Manifest } from '../src/core/journal'
import { LEB, plan, type Plan } from '../src/core/plan'
import { encodeRecord } from '../src/core/record'
import { RAW_PEB } from '../src/core/ubi'
import { be, uboot } from '../test/unit/fit'
import { idOf, LAYOUT, peb, toRaw, volumeTable } from '../test/unit/ubi-image'
import { rules, wideRules, type Backup } from './archive'
import { BOOT, softEcho } from './vault'

export interface KnownEcho extends Backup {
  rules: Plan
  wire: Backup
  volumes: Record<string, string>
  loaders: Record<'uboot_a' | 'uboot_b', Bytes>
  fingerprint: string
}

export interface Options {
  address?: string
  system?: number
  second?: boolean
  version?: number
  records?: number[]
  spoil?: (record: Bytes) => Bytes
  headless?: 'data' | 'unread' | 'empty'
}

interface Copy {
  volume: string
  lnum: number
  data: Uint8Array
  sqnum: bigint
  torn?: boolean
  headless?: boolean
}

const { peb: PEB, page, oob, nandChunk } = wideRules.limits
const { ubiMtd } = plan.device

const filled = (value: number): Uint8Array => new Uint8Array(1000).fill(value)

const fixed = (value: string): Bytes => {
  const out = new Uint8Array(16)
  out.set(utf8(value))
  return out
}

const lebsOf = (name: string): number => plan.volumes.find((volume) => volume.name === name)?.lebs as number

const identityOf = (address: string): Bytes => {
  const length = new Uint8Array(4)
  view(length).setUint32(0, address.length, true)
  return concat(fixed('beefdeed2.1'), fixed('mac_addr'), length, new Uint8Array(8), utf8(address))
}

const misc = (): Bytes => concat(new Uint8Array(0x360), Uint8Array.from([0, 0x41, 0x42, 0x42, 1, 0x8f, 0x8e, 0]))

const content = (address: string, system: number, version: number): [string, number, Uint8Array][] => {
  const fit = uboot(be(version))
  return [
    ['uboot_a', 0, fit], ['uboot_b', 0, fit], ['tee1', 0, fit], ['tee2', 0, fit], ['scp_a', 0, filled(0x51)], ['scp_b', 0, filled(0x51)],
    ['mcupm_a', 0, filled(0x52)], ['mcupm_b', 0, filled(0x52)], ['misc', 0, misc()], ['idme_nand', 0, identityOf(address)],
    ['boot_a', 0, filled(0x61)], ['boot_b', 0, filled(0x62)], ['system_a', 0, filled(system)], ['system_b', 1, filled(0x64)], ['cache', 2, filled(0x65)],
  ]
}

const recordAt = (lnum: number): [string, number, Bytes] => {
  if (lnum >= lebsOf('cache')) throw new Error(`cache has no block ${lnum} for a record`)
  return ['cache', lnum, encodeRecord({ seq: 4, active: 'b', flags: 7, maxFail: 3, buildA: '0123456789abcdef', buildB: 'fedcba9876543210' })]
}

const withinVolume = ([volume, lnum, data]: [string, number, Uint8Array]): [string, number, Uint8Array] =>
  [volume, Math.min(lnum, lebsOf(volume) - 1), data]

const unspoiled = (record: Bytes): Bytes => record

const flashBlock = ({ volume, lnum, data, sqnum, torn, headless }: Copy): Uint8Array => {
  const out = peb(7, { volume: volume === 'layout' ? LAYOUT : idOf(volume), lnum, sqnum, data })
  out.copyWithin(2048, 64, 128)
  out.fill(0xff, 64, 128)
  view(out).setUint32(16, 2048)
  view(out).setUint32(60, crcRaw(out.subarray(0, 60)) ^ (torn ? 1 : 0))
  if (headless) out.set([0], 2048)
  return out
}

const volumeData = (copies: Copy[], name: string): Bytes => {
  return concat(...Array.from({ length: lebsOf(name) }, (_, lnum) => {
    const data = padded(LEB)
    const held = copies.find((copy) => copy.volume === name && copy.lnum === lnum)
    if (held) data.set(held.data)
    return data
  }))
}

const volumeSha = (copies: Copy[], name: string): string => sha(volumeData(copies, name))

export const knownEcho = ({ address = '020000000001', system = 0x63, second = false, version = 2, records = [], spoil = unspoiled, headless }: Options = {}): KnownEcho => {
  const copies: Copy[] = [
    { volume: 'layout', lnum: 0, data: volumeTable(), sqnum: 1n },
    { volume: 'layout', lnum: 1, data: volumeTable(), sqnum: 2n },
    ...[
      ...content(address, system, version).map(withinVolume).filter(([name, lnum]) => name !== 'cache' || !records.includes(lnum)),
      ...records.map(recordAt).map(([volume, lnum, data]): [string, number, Uint8Array] => [volume, lnum, spoil(data)]),
    ].map(([volume, lnum, data], i) => ({ volume, lnum, data, sqnum: BigInt(100 + i) })),
  ]
  const boot = { ...(copies.find((copy) => copy.volume === 'boot_a') as Copy), sqnum: 1000n }
  const blocks = [
    ...copies, ...(second ? [{ ...boot, torn: true }] : []),
    ...(headless ? [{ ...boot, headless: true, ...(headless === 'empty' ? { data: new Uint8Array(LEB).fill(0xff) } : {}) }] : []),
  ]
  const unread = headless === 'unread' ? [blocks.length * PEB - page] : []
  const raw = toRaw(blocks.map(flashBlock))
  const mtds: Manifest['mtds'] = plan.known.partitions.map(({ name }, index) => ({
    index, size: index === ubiMtd ? blocks.length * PEB : PEB, erase: PEB, write: page, oob, name,
  }))
  const loader = new Uint8Array(RAW_PEB).fill(0x42)
  const step = (nandChunk / PEB) * RAW_PEB
  const pieces = new Map<string, Bytes>()
  const parts = expectedParts(mtds, wideRules).map((want) => {
    const data = want.mtd === ubiMtd ? new Uint8Array(raw.subarray(want.index * step, (want.index + 1) * step)) : loader.slice()
    pieces.set(partPath(want), data)
    const ecc = want.mtd === ubiMtd ? unread.filter((at) => at >= want.offset && at < want.offset + want.length) : []
    return { ...want, bytes: data.length, sha256: sha(data), ecc, boot: BOOT }
  })
  const asked = parts.map((part) => ({ ...part, index: part.offset / rules.limits.nandChunk }))
  return {
    manifest: { version: 1, mtds, parts, complete: true },
    pieces,
    wire: {
      manifest: { version: 1, mtds, parts: asked, complete: true },
      pieces: new Map(parts.map((part, i) => [partPath(asked[i] as (typeof asked)[number]), pieces.get(partPath(part)) as Bytes])),
    },
    rules: {
      ...wideRules,
      known: {
        partitions: mtds.map(({ name, size }) => ({ name, bytes: size })),
        bl2Prefix: sha(new Uint8Array(PEB).fill(0x42)).slice(0, 16),
        firmware: { tee: volumeSha(copies, 'tee1'), scp: volumeSha(copies, 'scp_a'), mcupm: volumeSha(copies, 'mcupm_a') },
      },
    },
    volumes: Object.fromEntries(plan.writable.map((name) => [name, volumeSha(copies, name)])),
    loaders: { uboot_a: volumeData(copies, 'uboot_a'), uboot_b: volumeData(copies, 'uboot_b') },
    fingerprint: volumeSha(copies, 'idme_nand'),
  }
}

export const SAYS = 'opendot-flash: '

const FACTORY_SYSTEMS = ['system_b', 'boot_b', 'system_a', 'boot_a', 'cache']
const EMPTY = '0'.repeat(64)
const LIST_NAMES = [...FACTORY_SYSTEMS, 'uboot_a', 'uboot_b']

export interface Job {
  code: number | null
  lines: string[]
}

export interface Image {
  bytes: number
  full: string
}

export interface EchoState {
  boot: string
  code: number
  attached: boolean
  access: boolean
  confirmed: string | null
  rolling: string | null
  job: 'none' | 'running' | 'done'
  stuck: boolean
  unit: string
  volumes: Record<string, string>
  marks: Record<string, [number, number]>
  record: string
  sound: { uboot_a: boolean; uboot_b: boolean }
  files: Map<string, Bytes>
  images: Map<string, Image>
  wrong: (job: Job, args: string[]) => Job
}

class Refused extends Error {
  readonly kind: 'REFUSED' | 'FAILED'
  constructor(kind: 'REFUSED' | 'FAILED', message: string) {
    super(message)
    this.kind = kind
  }
}

const die = (message: string): never => {
  throw new Refused('REFUSED', message)
}

const broken = (message: string): never => {
  throw new Refused('FAILED', message)
}

const unitLine = (unit: string): string => sha(utf8(`${sha(utf8(`opendot-save ${unit}`))}\n`))

export const knownSoft = (echo: KnownEcho) => {
  const soft = softEcho(echo.wire)
  const state: EchoState = {
    boot: BOOT,
    code: 0,
    attached: false,
    access: false,
    confirmed: null,
    rolling: null,
    job: 'none',
    stuck: false,
    unit: echo.fingerprint,
    volumes: { ...echo.volumes },
    marks: {},
    record: 'cache: no valid record, U-Boot starts slot a',
    sound: { uboot_a: true, uboot_b: true },
    files: soft.files,
    images: new Map(),
    wrong: (job) => job,
  }

  const capacity = (name: string): number => (plan.volumes.find((volume) => volume.name === name) ?? die(`there is no volume ${name}`)).lebs * LEB

  const attached = (): void => {
    if (!state.attached) die('ubi0 is not attached, run: opendot-flash attach')
  }

  const confirmed = (): void => {
    if (state.confirmed === null) die('the unit is not confirmed, detach and run: opendot-flash attach UNIT_SHA256')
    if (state.confirmed !== state.unit) die('this is not the unit that was confirmed at attach')
  }

  const status = (): string[] => [
    'MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard',
    'ubi0: 2027 blocks, 0 bad, ro_mode 0',
    ...plan.volumes.map(({ id, name }) => `volume ${id} ${name} upd_marker ${state.marks[name]?.[0] ?? 0} corrupted ${state.marks[name]?.[1] ?? 0}`),
    `unit ${state.unit}`,
    state.record,
  ]

  const clean = (name: string): boolean => !state.marks[name]?.some((mark) => mark !== 0)

  const imageAt = (name: string, path: string, sum: string): Image => {
    const ready = state.images.get(sum)
    if (ready) return ready
    const data = state.files.get(path) ?? die(`${path} is not a regular file with content`)
    if (sha(data) !== sum) die(`${path} does not have the expected SHA-256`)
    const full = data.length < capacity(name) ? concat(data, new Uint8Array(capacity(name) - data.length).fill(0xff)) : data
    const image = { bytes: data.length, full: sha(full) }
    state.images.set(sum, image)
    return image
  }

  const written = (name: string, path: string, sum: string): string => {
    const { bytes, full } = imageAt(name, path, sum)
    if (state.volumes[name] !== full && name.startsWith('system_')) state.volumes[name.replace('system', 'boot')] = EMPTY
    state.volumes[name] = full
    return `VERIFIED ${name} ${bytes} bytes ${sum}, upd_marker 0, corrupted 0`
  }

  const factory = (path: string, sum: string): string[] => {
    if (state.rolling !== null) die(`a rollback is already in progress, the next step is ${state.rolling}`)
    attached()
    confirmed()
    const file = state.files.get(path) ?? die(`${path} is not a regular file`)
    if (sha(file) !== sum) die(`${path} does not have the expected SHA-256`)
    const rows = new TextDecoder().decode(file).split('\n').slice(0, -1)
    if (rows.length !== 8) die(`${path} is not the list of a whole save, save again without naming volumes`)
    const listed = (name: string): string => {
      const found = rows.filter((row) => row.slice(64) === `  ${name}` && /^[0-9a-f]{64}$/.test(row.slice(0, 64)))
      if (found.length !== 1) die(`${path} has no single line for ${name}`)
      return (found[0] as string).slice(0, 64)
    }
    for (const name of LIST_NAMES) listed(`${name}.bin`)
    if (listed('unit') !== unitLine(state.unit)) die(`${path} was saved on another unit`)
    const beside = path.slice(0, path.lastIndexOf('/'))
    for (const name of ['uboot_a', 'uboot_b']) {
      const data = state.files.get(`${beside}/${name}.bin`) ?? die(`${beside}/${name}.bin is not a regular file`)
      if (data.length !== capacity(name) || sha(data) !== listed(`${name}.bin`)) die(`${beside}/${name}.bin does not have the SHA-256 that the list has for ${name}`)
    }
    const order = !state.sound.uboot_a && state.sound.uboot_b ? ['uboot_a', 'uboot_b'] : ['uboot_b', 'uboot_a']
    const unsound = !state.sound.uboot_a && !state.sound.uboot_b
      ? ['neither uboot_a nor uboot_b is known to be sound, do not start from the NAND before the loader steps']
      : []
    state.rolling = 'system_b factory'
    return [
      ...unsound,
      `factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, ${order.join(', ')}, userdata`,
      'every volume gets its saved content back as it is, no slot has to stay bootable',
    ]
  }

  const flash = ([command = '', ...args]: string[]): string[] => {
    const [first = '', second = '', third = '', fourth = ''] = args
    if (command === 'attach') {
      const was = state.attached
      state.attached = true
      state.confirmed = null
      if (first !== '' && first !== state.unit) {
        state.attached = was
        broken(`this is another unit, its fingerprint is ${state.unit}; ${was ? 'UBI stays attached' : 'UBI was attached for this check, which may move or erase blocks, and is detached again'}`)
      }
      state.confirmed = first === '' ? null : first
      return [...status(), ...(state.confirmed === null ? ['the unit is not confirmed, nothing can be written'] : [])]
    }
    if (command === 'status') {
      attached()
      return status()
    }
    if (command === 'verify') {
      attached()
      if (Number(second) > capacity(first)) die(`${first} has only ${capacity(first)} bytes`)
      if (Number(second) !== capacity(first) || !clean(first) || state.volumes[first] !== third) broken(`${first} does not hold this content, or its upd_marker is not 0`)
      return [`VERIFIED ${first} ${second} bytes ${third}, upd_marker 0, corrupted 0`]
    }
    if (command === 'rollback' && first === 'factory') return factory(second, third)
    if (command === 'detach') {
      state.attached = false
      state.confirmed = null
      return ['ubi0 is detached; go on with block status for a bench check, or end the session with: reboot -f, then cut the power for 10 s']
    }
    if (command === 'write') {
      attached()
      confirmed()
      return [written(first, second, third)]
    }
    if (command === 'provision') {
      attached()
      confirmed()
      if (!state.access) die('userdata has no techo5-linux')
      return ['VERIFIED userdata/opendot/api.key', 'VERIFIED techo5-linux unchanged']
    }
    if (command === 'access' || command === 'baseline') {
      attached()
      confirmed()
      if (first === 'undo') die('this Echo does not model access undo')
      if (first === 'check') {
        if (state.access) die('userdata already holds techo5-linux')
        return ['VERIFIED userdata has no opendot and no techo5-linux']
      }
      if (command === 'baseline') return []
      state.access = true
      return ['VERIFIED the rest of userdata unchanged']
    }
    if (command === 'verify-pair') {
      attached()
      if (state.volumes.uboot_a !== state.images.get(second)?.full || state.volumes.uboot_b !== state.images.get(fourth)?.full) broken('the pair is another one')
      return [`VERIFIED PAIR uboot_a ${second} uboot_b ${fourth}, one build for both slots`]
    }
    if (command === 'write-pair') {
      attached()
      confirmed()
      return [written('uboot_a', first, second), written('uboot_b', third, fourth), `VERIFIED PAIR uboot_a ${second} uboot_b ${fourth}, one build for both slots`]
    }
    return die(`unknown command ${command}`)
  }

  const run = (args: string[]): Job => {
    try {
      return { code: state.code, lines: flash(args).map((line) => `${SAYS}${line}`) }
    } catch (error) {
      if (!(error instanceof Refused)) throw error
      return { code: 1, lines: [`${SAYS}${error.kind}: ${error.message}`] }
    }
  }

  let done: Job = { code: 0, lines: [] }
  soft.answer = (command, lines) => {
    if (command.name === 'hello') {
      const rolling = state.rolling === null ? 'none' : state.rolling.replaceAll(' ', '+')
      return [`OK boot=${state.boot} mem=100000 flash=x attached=${state.attached ? 1 : 0} rolling=${rolling} job=${state.job}`]
    }
    if (command.name === 'flash') {
      const args = command.words.slice(1)
      done = state.wrong(run(args), args)
      soft.log = utf8(done.lines.map((line) => `${line}\n`).join(''))
      return ['OK']
    }
    if (command.name === 'reap' && !state.stuck) state.job = 'none'
    if (command.name === 'poll') return [`OK done ${done.code ?? '-'} ${soft.log.length}`]
    if (command.name === 'log') return [`OK ${soft.log.length} ${sha(soft.log)}`]
    return lines
  }

  const restart = (boot: string): void => {
    Object.assign(state, { boot, attached: false, confirmed: null, rolling: null })
    state.files.clear()
  }

  const upload = async (list: Bytes): Promise<string> => {
    state.files.set('/run/od1/files/factory/sums', list)
    for (const name of ['uboot_a', 'uboot_b'] as const) state.files.set(`/run/od1/files/factory/${name}.bin`, echo.loaders[name])
    return '/run/od1/files/factory/sums'
  }

  return { soft, state, restart, upload }
}

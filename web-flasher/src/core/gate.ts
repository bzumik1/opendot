import { ACCESS_FILES, type AccessFiles } from './access'
import { layout, type Entry, type Expected, type Signed } from './archive'
import { partPath } from './backup'
import { sha, utf8, type Bytes } from './bytes'
import { capture, type Reading, type Sealed, type Vault } from './capture'
import { identify, known, savedVolume, wayBack, type VerifiedBackup, type WayBack } from './identify'
import type { Manifest } from './journal'
import type { Od1, Outcome } from './od1'
import { FIT, SYSTEM } from './package'
import type { Plan } from './plan'
import type { Release } from './release'
import { bytesSource, digestSource, type Digest, type Source } from './store'
import { LinkLost, Stop } from './stop'
import { compareIdme, otherImage } from './ubi'

export type Phase = 'nothing' | 'attached' | 'writing' | 'written'

export interface SessionRecord {
  read(): Promise<string | null>
  write(phase: Phase): Promise<void>
}

type Progress = (done: number, total: number) => void

export interface Safe extends Vault {
  file(): Promise<Blob>
  check(expected: Expected, progress?: Progress): Promise<{ size: number; sha256: string; manifest: Manifest; release: Release }>
  digest(file: Blob, progress?: Progress): Promise<{ sha256: string }>
  drop(): void
}

export type Echo = Pick<Od1, 'hello' | 'mtds' | 'nand' | 'get' | 'put' | 'path' | 'remove' | 'flash' | 'drain'>

export interface Reads {
  signed: Signed
  open: (role: string) => Promise<Source>
  draw: () => Promise<AccessFiles>
  progress?: Progress
}

export type Upload = (list: Bytes) => Promise<string>

export type Download = (file: Blob, name: string) => unknown

export interface Facts {
  readonly fingerprint: string
  readonly sha256: string
  readonly release: string
  readonly volumes: Readonly<Record<string, string>>
}

export interface Binding {
  sha256: string | null
  reading: string | null
  fingerprint: string | null
  release: string | null
  connection: number
}

declare const proof: unique symbol

export interface Taken {
  readonly [proof]: 'taken'
}

export interface Copied {
  readonly [proof]: 'copied'
}

export interface Recognised {
  readonly [proof]: 'recognised'
}

export interface Accepted {
  readonly [proof]: 'accepted'
}

export interface Permit {
  readonly [proof]: 'permit'
}

export interface Chosen {
  readonly [proof]: 'chosen'
}

interface Held {
  sealed: Sealed
  stamp: Binding
}

interface Copy extends Held {
  manifest: Manifest
  release: Release
}

interface Original extends Copy {
  volumes: WayBack['volumes']
  idmePeb: number
}

interface Opened {
  step: Step
  full: string | null
  before: string | null
}

interface Approval extends Original {
  identityAt: number
  acceptance: string | null
  original: boolean
  sure: Map<string, string>
  open: Map<string, Opened>
  written: Set<string>
  images: Map<string, Digest>
}

interface Grant extends Held {
  approval: Approval
}

interface Target {
  line: string
  full: string | null
}

type Step = keyof typeof OPENS

type Search = (done: number, total: number) => void

interface Work {
  args: string[]
  targets: Record<string, Target>
}

type BuildVolume = keyof typeof IMAGES

const PHASES: Phase[] = ['nothing', 'attached', 'writing', 'written']
const SAVED = ['boot_a', 'boot_b', 'system_a', 'system_b', 'cache', 'uboot_a', 'uboot_b']
const SAYS = 'opendot-flash: '
const MTD_LINE = 'MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard'
const NO_RECORD = 'cache: no valid record, U-Boot starts slot a'
const ORDER_HEAD = `${SAYS}factory rollback order: `
const ORDER = `${ORDER_HEAD}system_b, boot_b, system_a, boot_a, the saved cache, uboot_b, uboot_a, userdata`
const UNTOUCHED = 'VERIFIED userdata has no opendot and no techo5-linux'
const IMAGES = { system_a: SYSTEM, system_b: SYSTEM, boot_a: FIT, boot_b: FIT } as const
const SETTINGS = { access: 'VERIFIED the rest of userdata unchanged', provision: 'VERIFIED techo5-linux unchanged' }
const WRITTEN = [...SAVED, ...Object.keys(SETTINGS)]
const BEFORE_VOLUMES: Step[] = ['access', 'provision', 'baseline']
const UNSOUND = 'neither uboot_a nor uboot_b'
const ANOTHER = 'This is not the Echo of this backup, or its memory is not what was read. Connect the Echo of this backup, or read this one again.'

export const OPENS = {
  access: ['access'],
  provision: ['provision'],
  baseline: [],
  system_a: ['system_a', 'boot_a'],
  system_b: ['system_b', 'boot_b'],
  boot_a: ['boot_a'],
  boot_b: ['boot_b'],
  cache: ['cache'],
  'write-pair': ['uboot_a', 'uboot_b'],
} as const satisfies Record<string, readonly string[]>

export class Unsupported extends Stop {
  readonly checks: string[]
  constructor(checks: string[]) {
    super('E_DEVICE', 'This Echo is not one that this installer knows. Nothing was changed on it.')
    this.name = 'Unsupported'
    this.checks = checks
  }
}

export class Uncertain extends Stop {
  readonly checks: string[]
  constructor(checks: string[]) {
    super('E_BACKUP', 'It is not certain that the backup holds everything. Nothing was changed on the Echo.')
    this.name = 'Uncertain'
    this.checks = checks
  }
}

export const phaseOf = (text: string | null): Phase => (text === null ? 'nothing' : (PHASES.find((phase) => phase === text) ?? 'writing'))

export const bound = (held: Binding, present: Binding): boolean =>
  held.sha256 === present.sha256 && held.reading === present.reading && held.fingerprint === present.fingerprint &&
  held.release === present.release && held.connection === present.connection

const blank = (connection: number): Binding => ({ sha256: null, reading: null, fingerprint: null, release: null, connection })

const outdated = (): Stop => new Stop('E_SESSION', 'This step is not valid any more. Go back to the last step that the page offers.')

const installed = (): Stop => new Stop('E_STATE', 'Everything was written. Nothing more is written to the Echo.')

export const listOf = (volumes: Record<string, string>, fingerprint: string): Bytes => {
  const unit = sha(utf8(`${sha(utf8(`opendot-save ${fingerprint}`))}\n`))
  return utf8(`${SAVED.map((name) => `${volumes[name]}  ${name}.bin\n`).join('')}${unit}  unit\n`)
}

export const fileName = (day: Date): string =>
  `opendot-zaloha-${[day.getFullYear(), day.getMonth() + 1, day.getDate()].map((part) => String(part).padStart(2, '0')).join('-')}.tar`

const passed = (outcome: Outcome, wanted: string[], code: string, message: string): void => {
  if (outcome.code !== 0 || !wanted.every((line) => outcome.lines.includes(`${SAYS}${line}`))) throw new Stop(code, message)
}

const factory = (status: Outcome, rules: Plan): void => {
  const volumes = rules.volumes.map(({ id, name }) => `volume ${id} ${name} upd_marker 0 corrupted 0`)
  const message = 'The memory of the Echo is not in its factory state, so nothing is written.'
  passed(status, [NO_RECORD, ...volumes], 'E_FLASHSTATE', message)
  if (!status.lines.some((line) => line.includes(', ro_mode 0'))) throw new Stop('E_FLASHSTATE', message)
}

const evidence = (name: string, bytes: number, sum: string): string => `VERIFIED ${name} ${bytes} bytes ${sum}, upd_marker 0, corrupted 0`

const target = (name: string, { bytes, sha256, full }: Digest): Target => ({ line: evidence(name, bytes, sha256), full })

const accepted = (outcome: Outcome): boolean =>
  outcome.code === 0 && outcome.lines.filter((line) => line.startsWith(ORDER_HEAD)).join('\n') === ORDER &&
  !outcome.lines.some((line) => line.includes(UNSOUND))

const use = <H>(proofs: WeakMap<object, H>, given: object): H => {
  const held = proofs.get(given)
  if (!held) throw new Stop('E_SESSION', 'This step was not passed in this session.')
  return held
}

const mint = <P, H>(proofs: WeakMap<object, H>, held: H): P => {
  const made = Object.freeze({})
  proofs.set(made, held)
  return made as P
}

export interface Setup {
  rules: Plan
  record: SessionRecord
  vault: () => Safe
  download: Download
  opened: (chosen: Chosen) => Blob | null
}

export const openGate = async ({ rules, record, vault, download, opened }: Setup) => {
  const kept = await record.read().catch(() => '')
  const readable = kept === null || PHASES.some((name) => name === kept)
  let phase = phaseOf(kept)
  let present = blank(0)
  let safe: Safe | null = null
  let source: Reading | null = null
  let link: { od: Echo; boot: string } | null = null
  let seen: string | null = null
  let doubt = false
  let lost = false
  let confirmed: Approval | null = null
  let granted: Grant | null = null
  let stepping = false
  let noting = false
  let noted: Promise<void> = Promise.resolve()
  const waiting = new Set<() => void>()
  const talking = new WeakSet<Echo>()
  const takens = new WeakMap<object, Held>()
  const copies = new WeakMap<object, Copy>()
  const originals = new WeakMap<object, Original>()
  const approvals = new WeakMap<object, Approval>()
  const permits = new WeakMap<object, Grant>()

  const changed = (): void => waiting.forEach((wake) => wake())

  const voided = (): void => {
    present = blank(present.connection)
    source = null
    changed()
    safe?.drop()
    safe = null
  }

  const disconnected = (): void => {
    link = null
    confirmed = null
    present = { ...present, connection: present.connection + 1 }
    changed()
  }

  const alive = (): void => {
    if (lost) throw new Stop('E_TAB', 'This tab does not hold the flasher any more. Close the other ones and reload the page.')
  }

  const connected = (connection: number): void => {
    alive()
    if (connection !== present.connection) throw new LinkLost()
  }

  const linked = () => {
    if (!link) throw new LinkLost()
    return link
  }

  const installing = (): void => {
    if (phase === 'writing' || phase === 'written') {
      throw new Stop('E_STATE', 'Writing to the Echo had begun, so only the way back to the original system is possible.')
    }
  }

  const same = (ticket: Binding) => (): void => {
    connected(ticket.connection)
    if (!bound(ticket, present)) throw outdated()
  }

  const holds = (ticket: Binding, sealed: Sealed) => (): void => {
    same(ticket)()
    if (sealed.stale()) throw outdated()
  }

  const onPresentLink = (stamp: Binding): Binding => ({ ...stamp, connection: present.connection })

  const during = async <T>(valid: () => void, work: () => Promise<T>): Promise<T> => {
    valid()
    let wake = (): void => {}
    const ended = new Promise<never>((_, reject) => {
      wake = () => {
        try {
          valid()
        } catch (error) {
          reject(error)
        }
      }
    })
    waiting.add(wake)
    try {
      const value = await Promise.race([work(), ended])
      valid()
      return value
    } finally {
      waiting.delete(wake)
    }
  }

  const ask = async <T>(od: Echo, work: () => Promise<T>): Promise<T> => {
    const { connection } = present
    talking.add(od)
    try {
      return await work()
    } catch (error) {
      if (error instanceof LinkLost && connection === present.connection) disconnected()
      throw error
    } finally {
      talking.delete(od)
    }
  }

  const free = (): void => {
    if (stepping || noting || (link && talking.has(link.od))) throw new Stop('E_BUSY', 'The last step is not finished yet.')
  }

  const alone = async <T>(work: () => Promise<T>): Promise<T> => {
    free()
    stepping = true
    try {
      return await work()
    } finally {
      stepping = false
    }
  }

  const sealing = async (reading: Reading, unit: AccessFiles, valid: () => void): Promise<Taken> => {
    const sealed = await during(valid, () => reading.seal(unit))
    present = { ...present, reading: sealed.reading, release: sha(sealed.expected.signed.json) }
    return mint(takens, { sealed, stamp: present })
  }

  const stored = async ({ sealed, manifest, release }: Copy): Promise<(name: string) => Source> => {
    const held = safe as Safe
    const file = await held.file()
    const { json, signature } = sealed.expected.signed
    const { entries } = layout(rules, manifest.mtds, release, json.length, signature.length)
    return (name) => {
      const { data, size } = entries.find((entry) => entry.name === name) as Entry
      return {
        size,
        read: async (offset, length) => {
          try {
            return new Uint8Array(await file.slice(data + offset, data + offset + length).arrayBuffer())
          } catch {
            held.drop()
            throw new Stop('E_DISK', 'The storage of the browser was lost.')
          }
        },
      }
    }
  }

  const pieces = async (held: Copy): Promise<VerifiedBackup> => {
    const entry = await stored(held)
    return {
      manifest: held.manifest,
      piece: async (mtd, index) => {
        const source = entry(partPath({ mtd, index }))
        return source.read(0, source.size)
      },
    }
  }

  const write = async (next: Phase): Promise<void> => {
    try {
      await record.write(next)
      phase = next
    } catch {
      throw new Stop('E_DISK', 'The storage of the browser could not keep a note of this step, so it was not done.')
    } finally {
      noting = false
    }
  }

  const note = (next: Phase): Promise<void> => {
    if (PHASES.indexOf(next) <= PHASES.indexOf(phase)) return Promise.resolve()
    noting = true
    noted = write(next)
    return noted
  }

  const gone = (): never => {
    voided()
    throw new Stop('E_DISK', 'The working copy of the backup is gone or changed, so everything has to be read again.')
  }

  const intact = async ({ sealed }: Held, ticket: Binding): Promise<void> => {
    holds(ticket, sealed)()
    const size = await during(same(ticket), () => (safe as Safe).size().catch(() => null))
    if (size !== sealed.size) gone()
  }

  const whole = async ({ sealed, stamp }: Held, ticket: Binding): Promise<void> => {
    const verdict = await during(same(ticket), () => (safe as Safe).check(sealed.expected).catch(() => null))
    if (!verdict || verdict.sha256 !== stamp.sha256 || verdict.size !== sealed.size) gone()
  }

  const command = (valid: () => void, od: Echo, boot: string, args: string[], onLine?: (line: string) => void, leaving = (): void => {}): Promise<Outcome> =>
    during(valid, () => ask(od, async () => {
      let asked = false
      const outcome = await od.flash(args, onLine, (now) => {
        asked = true
        valid()
        if (now !== boot) throw new LinkLost()
        leaving()
      })
      if (!asked) throw new Stop('E_STATE', 'This connection does not ask before it sends a command, so it is not used.')
      return outcome
    }))

  const greeted = async (valid: () => void, od: Echo, boot: string) => {
    const same = async () => {
      const hello = await during(valid, () => ask(od, () => od.hello()))
      if (hello.boot !== boot) {
        disconnected()
        throw new LinkLost()
      }
      return hello
    }
    let hello = await same()
    if (hello.job !== 'none') {
      await during(valid, () => ask(od, () => od.drain()))
      hello = await same()
    }
    if (hello.job !== 'none') throw new Stop('E_BUSY', 'The Echo still works on the last command.')
    if (hello.rolling !== null) {
      throw new Stop('E_STATE', 'An earlier check is still open on the Echo. Cut its power, plug it in again and go on.')
    }
    return hello
  }

  const chunkNow = async (od: Echo, offset: number, length: number): Promise<Bytes> => {
    const read = await od.nand(rules.device.ubiMtd, offset, length)
    const now = await od.get('chunk', read.size, read.sha256)
    await od.remove('chunk')
    return now
  }

  const identityMoved = async (held: Original, saved: Uint8Array, valid: () => void, od: Echo, onSearch?: Search): Promise<number | null> => {
    const { ubiMtd } = rules.device
    const { nandChunk, peb } = rules.limits
    const { size } = held.manifest.mtds.find(({ index }) => index === ubiMtd) as Manifest['mtds'][number]
    for (let offset = 0; offset < size; offset += nandChunk) {
      onSearch?.(offset, size)
      const now = await during(valid, () => ask(od, () => chunkNow(od, offset, Math.min(nandChunk, size - offset))))
      for (let at = 0; at < now.length; at += saved.length) {
        if (compareIdme(saved, now.subarray(at, at + saved.length)) === 'same') return offset / peb + at / saved.length
      }
    }
    return null
  }

  const sameFlash = async (held: Approval, valid: () => void, od: Echo, onSearch?: Search): Promise<void> => {
    const { peb, page, oob, nandChunk } = rules.limits
    const perPiece = nandChunk / peb
    const rawPeb = (peb / page) * (page + oob)
    const start = (held.idmePeb % perPiece) * rawPeb
    const piece = await during(valid, async () => (await pieces(held)).piece(rules.device.ubiMtd, Math.floor(held.idmePeb / perPiece)))
    const saved = piece.subarray(start, start + rawPeb)
    const now = await during(valid, () => ask(od, () => chunkNow(od, held.identityAt * peb, peb)))
    if (compareIdme(saved, now) === 'same') return
    if (otherImage(saved, now)) throw new Stop('E_DEVICE', ANOTHER)
    const at = await identityMoved(held, saved, valid, od, onSearch)
    if (at === null) throw new Stop('E_DEVICE', ANOTHER)
    held.identityAt = at
  }

  const capacity = (name: string): number => (rules.volumes.find((volume) => volume.name === name)?.lebs as number) * rules.limits.leb

  const sumOf = (held: Copy, role: string): string => held.release.files.find((file) => file.role === role)?.sha256 as string

  const unopened = (): Stop => new Stop('E_STATE', 'The flash of the Echo was not opened on this connection. Open it first.')

  const isConfirmed = (held: Approval): void => {
    if (confirmed !== held) throw unopened()
  }

  const unfinished = (names: string[]): Stop =>
    new Stop('E_STATE', `This is not confirmed yet, so it is written before anything else: ${names.join(', ')}.`)

  const proven = (held: Approval): void => {
    if (!held.original) throw new Stop('E_STATE', 'It was not checked yet that this Echo has its original settings, so nothing is written.')
  }

  const settle = (held: Approval, name: string, full: string | null): void => {
    held.open.delete(name)
    held.written.add(name)
    if (full !== null) held.sure.set(name, full)
  }

  const holding = async (name: string, sum: string, valid: () => void, od: Echo, boot: string, onLine?: (line: string) => void): Promise<boolean> => {
    const bytes = capacity(name)
    const { code, lines } = await command(valid, od, boot, ['verify', name, String(bytes), sum], onLine)
    return code === 0 && lines.includes(`${SAYS}${evidence(name, bytes, sum)}`)
  }

  const verified = async (held: Approval, valid: () => void, od: Echo, boot: string, onLine?: (line: string) => void): Promise<void> => {
    for (const name of SAVED) {
      const sum = held.sure.get(name)
      if (sum !== undefined && !(await holding(name, sum, valid, od, boot, onLine))) throw new Stop('E_FLASHSTATE', `The Echo does not hold ${name} as it should.`)
    }
  }

  const imageOf = async (held: Approval, volume: string, role: string, valid: () => void): Promise<Digest> => {
    const size = capacity(volume)
    const key = `${role} ${size}`
    const ready = held.images.get(key)
    if (ready) return ready
    const digest = await during(valid, async () => digestSource((await stored(held))(`release/${role}`), size))
    if (digest.sha256 !== sumOf(held, role)) gone()
    held.images.set(key, digest)
    return digest
  }

  const grant = async (held: Approval, ticket: Binding, od: Echo, boot: string): Promise<Permit> => {
    const valid = holds(ticket, held.sealed)
    await verified(held, valid, od, boot)
    await whole(held, ticket)
    valid()
    granted = { sealed: held.sealed, stamp: ticket, approval: held }
    return mint(permits, granted)
  }

  const readOnly = (args: (held: Approval) => string[], onLine?: (line: string) => void): Promise<Outcome> =>
    alone(async () => {
      const { od, boot } = linked()
      if (!confirmed) throw unopened()
      return command(holds(onPresentLink(confirmed.stamp), confirmed.sealed), od, boot, args(confirmed), onLine)
    })

  const allowed = (own: Grant) => {
    if (phase === 'written') throw installed()
    const { od, boot } = linked()
    const valid = holds(own.stamp, own.sealed)
    valid()
    isConfirmed(own.approval)
    if (granted !== own) throw outdated()
    return { od, boot, valid }
  }

  const reconcile = async (held: Approval, valid: () => void, od: Echo, boot: string): Promise<void> => {
    const has = async (name: string, sum: string | null): Promise<boolean> => sum !== null && holding(name, sum, valid, od, boot)
    for (const step of new Set([...held.open.values()].map((entry) => entry.step))) {
      const found: { name: string; entry: Opened; full: boolean; before: boolean }[] = []
      for (const [name, entry] of [...held.open].filter(([, opened]) => opened.step === step)) {
        const full = await has(name, entry.full)
        found.push({ name, entry, full, before: full ? entry.full === entry.before : await has(name, entry.before) })
      }
      const unchanged = found.every(({ before }) => before)
      for (const { name, entry, full } of found) {
        if (full) {
          settle(held, name, entry.full)
        } else if (unchanged) {
          held.open.delete(name)
          held.sure.set(name, entry.before as string)
        } else {
          entry.before = null
        }
      }
    }
  }

  const uploaded = (valid: () => void, od: Echo, folder: string, files: AccessFiles): Promise<string> =>
    during(valid, () => ask(od, async () => {
      await od.remove(folder)
      for (const name of ACCESS_FILES.filter((file) => file.startsWith('access/'))) {
        await od.put(name.replace('access', folder), bytesSource(files[name]))
      }
      return od.path(folder)
    }))

  const writing = async (permit: Permit, step: Step, work: (held: Approval, valid: () => void, od: Echo) => Promise<Work> | Work, onLine?: (line: string) => void): Promise<Outcome> => {
    const own = use(permits, permit)
    const held = own.approval
    const opens: readonly string[] = OPENS[step]
    return alone(async () => {
      const { od, boot, valid } = allowed(own)
      proven(held)
      const left = [...held.open.keys()].filter((name) => !opens.includes(name))
      if (left.length > 0) throw unfinished([...held.open.keys()])
      if (!BEFORE_VOLUMES.includes(step) && !Object.keys(SETTINGS).every((name) => held.written.has(name))) {
        throw new Stop('E_STATE', 'The settings are written before anything in the memory of the Echo is.')
      }
      if (step === 'provision' && !held.written.has('access')) throw new Stop('E_STATE', 'The access files are written before the other settings.')
      if (phase !== 'writing') await intact(own, own.stamp)
      const { args, targets } = await work(held, valid, od)
      await during(valid, () => note('writing'))
      const outcome = await command(valid, od, boot, args, onLine, () => {
        for (const name of opens) {
          const full = targets[name]?.full ?? null
          if (full !== null && full !== held.sure.get(name)) held.written.delete(name)
          held.open.set(name, { step, full, before: held.open.get(name)?.before ?? held.sure.get(name) ?? null })
          held.sure.delete(name)
        }
      })
      for (const [name, { line, full }] of Object.entries(targets)) {
        if (outcome.code === 0 && outcome.lines.includes(`${SAYS}${line}`)) settle(held, name, full)
      }
      if (opens.some((name) => !held.open.has(name))) for (const entry of held.open.values()) entry.before = null
      return outcome
    })
  }

  const session = {
    phase: (): Phase => phase,
    readable: (): boolean => readable,
    begun: (): boolean => noting || phase === 'writing' || phase === 'written',

    connect: async (od: Echo, notFromFlash = false): Promise<void> => {
      disconnected()
      const { connection } = present
      doubt ||= notFromFlash !== true
      const { boot } = await during(() => connected(connection), () => od.hello())
      if (seen !== null && seen !== boot && doubt) voided()
      seen = boot
      doubt = false
      link = { od, boot }
    },

    disconnected,

    flashStarted: voided,

    read: async ({ signed, open, draw, progress }: Reads): Promise<Taken> => {
      alive()
      installing()
      const { od, boot } = linked()
      free()
      const { connection } = present
      if ((await greeted(() => connected(connection), od, boot)).attached) {
        throw new Stop('E_STATE', 'The flash of the Echo is open already, so it cannot be read. Cut its power, plug it in again and start over.')
      }
      voided()
      const mine = vault()
      safe = mine
      const at = present
      const valid = (): void => {
        connected(at.connection)
        if (present !== at) throw outdated()
      }
      try {
        const fresh = await during(valid, () => ask(od, () => capture({ rules, od, boot, vault: mine, signed, open, progress })))
        const unit = fresh.former ?? (await during(valid, draw))
        const taken = await sealing(fresh, unit, valid)
        source = fresh
        return taken
      } catch (error) {
        if (error instanceof LinkLost && at.connection === present.connection) disconnected()
        void mine.close().catch(() => {})
        throw error
      }
    },

    reseal: async (unit: AccessFiles): Promise<Taken> => {
      alive()
      installing()
      if (!source) throw outdated()
      present = { ...present, sha256: null, fingerprint: null }
      const at = present
      changed()
      const valid = (): void => {
        alive()
        if (present !== at) throw outdated()
      }
      return sealing(source, unit, valid)
    },

    check: async (taken: Taken, progress?: Progress): Promise<Copied> => {
      const held = use(takens, taken)
      const valid = holds(onPresentLink(held.stamp), held.sealed)
      const { manifest, release, sha256 } = await during(valid, () => (safe as Safe).check(held.sealed.expected, progress))
      present = { ...present, sha256 }
      return mint(copies, { sealed: held.sealed, stamp: present, manifest, release })
    },

    recognise: async (copied: Copied): Promise<Recognised> => {
      const held = use(copies, copied)
      const found = await during(holds(onPresentLink(held.stamp), held.sealed), async () => {
        const backup = await pieces(held)
        const identity = await identify(rules, backup)
        if (!known(identity)) throw new Unsupported(identity.checks.filter((check) => !check.ok).map((check) => check.id))
        if (identity.unclear.length > 0) throw new Uncertain([...identity.unclear])
        const { volumes, idmePeb, recorded } = await wayBack(backup, identity)
        if (recorded) throw new Unsupported(['opendot'])
        return { fingerprint: identity.fingerprint, volumes, idmePeb }
      })
      present = { ...present, fingerprint: found.fingerprint }
      return mint(originals, { ...held, stamp: present, volumes: found.volumes, idmePeb: found.idmePeb })
    },

    save: async (recognised: Recognised): Promise<void> => {
      const held = use(originals, recognised)
      const valid = holds(onPresentLink(held.stamp), held.sealed)
      const file = await during(valid, () => (safe as Safe).file())
      await during(valid, async () => download(file, fileName(new Date())))
    },

    accept: async (recognised: Recognised, chosen: Chosen, progress?: Progress): Promise<Accepted> => {
      const held = use(originals, recognised)
      const differs = (): Stop => new Stop('E_FILE', 'This is not the saved backup. Choose the file again, or save it again.')
      const file = opened(chosen)
      if (!file || file.size !== held.sealed.size) throw differs()
      const { sha256 } = await during(holds(onPresentLink(held.stamp), held.sealed), () => (safe as Safe).digest(file, progress))
      if (sha256 !== held.stamp.sha256 || file.size !== held.sealed.size) throw differs()
      return mint(approvals, {
        ...held, identityAt: held.idmePeb, acceptance: null, original: false, sure: new Map(SAVED.map((name) => [name, held.volumes[name] as string])),
        open: new Map<string, Opened>(), written: new Set<string>(), images: new Map<string, Digest>(),
      })
    },

    acceptWayBack: async (given: Accepted, upload: Upload, onLine?: (line: string) => void): Promise<void> => {
      const held = use(approvals, given)
      return alone(async () => {
        installing()
        const { od, boot } = linked()
        const valid = holds(onPresentLink(held.stamp), held.sealed)
        valid()
        isConfirmed(held)
        held.acceptance = null
        granted = null
        factory(await command(valid, od, boot, ['status'], onLine), rules)
        await greeted(valid, od, boot)
        await verified(held, valid, od, boot, onLine)
        const list = listOf(held.volumes, held.stamp.fingerprint as string)
        const path = await during(valid, () => ask(od, () => upload(list)))
        const outcome = await command(valid, od, boot, ['rollback', 'factory', path, sha(list)], onLine)
        if (!accepted(outcome)) throw new Stop('E_FLASH', 'The way back was not accepted by the Echo, so nothing is written.')
        held.acceptance = boot
        confirmed = null
        passed(await command(valid, od, boot, ['detach'], onLine), [], 'E_FLASH', 'The flash of the Echo could not be closed.')
      })
    },

    permit: async (given: Accepted): Promise<Permit> => {
      const held = use(approvals, given)
      return alone(async () => {
        installing()
        const { od, boot } = linked()
        const ticket = onPresentLink(held.stamp)
        const valid = holds(ticket, held.sealed)
        valid()
        if (held.acceptance === null) throw new Stop('E_STATE', 'The Echo did not accept the way back yet.')
        if (held.acceptance === boot) throw new Stop('E_STATE', 'The Echo was not started again.')
        isConfirmed(held)
        granted = null
        held.original = false
        await greeted(valid, od, boot)
        return grant(held, ticket, od, boot)
      })
    },

    proceed: async (given: Accepted): Promise<Permit> => {
      const held = use(approvals, given)
      return alone(async () => {
        if (phase === 'written') throw installed()
        if (phase !== 'writing') throw new Stop('E_STATE', 'Nothing was being written, so there is nothing to go on with.')
        const { od, boot } = linked()
        const ticket = onPresentLink(held.stamp)
        const valid = holds(ticket, held.sealed)
        valid()
        isConfirmed(held)
        proven(held)
        granted = null
        await greeted(valid, od, boot)
        await reconcile(held, valid, od, boot)
        return grant(held, ticket, od, boot)
      })
    },

    facts: (given: Accepted): Facts => {
      const held = use(approvals, given)
      holds(onPresentLink(held.stamp), held.sealed)()
      return Object.freeze({
        fingerprint: held.stamp.fingerprint as string,
        sha256: held.stamp.sha256 as string,
        release: held.release.name,
        volumes: Object.freeze({ ...held.volumes }),
      })
    },

    loaders: async (given: Accepted): Promise<Record<'uboot_a' | 'uboot_b', Bytes>> => {
      const held = use(approvals, given)
      const saved = await during(holds(onPresentLink(held.stamp), held.sealed), async () => {
        const backup = await pieces(held)
        return { uboot_a: await savedVolume(backup, 'uboot_a'), uboot_b: await savedVolume(backup, 'uboot_b') }
      })
      const same = (name: 'uboot_a' | 'uboot_b'): Bytes => (saved[name].sha256 === held.volumes[name] ? saved[name].data : gone())
      return { uboot_a: same('uboot_a'), uboot_b: same('uboot_b') }
    },

    echo: {
      attach: async (given: Accepted, onLine?: (line: string) => void, onSearch?: Search): Promise<void> => {
        const held = use(approvals, given)
        return alone(async () => {
          if (phase === 'written') throw installed()
          const { od, boot } = linked()
          const ticket = onPresentLink(held.stamp)
          const valid = holds(ticket, held.sealed)
          await intact(held, ticket)
          confirmed = null
          if (phase !== 'writing') granted = null
          const hello = await greeted(valid, od, boot)
          if (!hello.attached) await sameFlash(held, valid, od, onSearch)
          await during(valid, () => note('attached'))
          const fingerprint = held.stamp.fingerprint as string
          const outcome = await command(valid, od, boot, ['attach', fingerprint], onLine)
          if (outcome.lines.some((line) => line.includes('this is another unit'))) throw new Stop('E_DEVICE', ANOTHER)
          passed(outcome, [MTD_LINE, `unit ${fingerprint}`], 'E_FLASH', 'The flash of the Echo could not be opened.')
          confirmed = held
        })
      },

      status: (onLine?: (line: string) => void): Promise<Outcome> => readOnly(() => ['status'], onLine),

      verify: (volume: string, bytes: number, sum: string, onLine?: (line: string) => void): Promise<Outcome> =>
        readOnly(() => ['verify', volume, String(bytes), sum], onLine),

      verifyPair: (a: string, b: string, onLine?: (line: string) => void): Promise<Outcome> =>
        readOnly((held) => ['verify-pair', a, sumOf(held, 'uboot_a'), b, sumOf(held, 'uboot_b')], onLine),

      detach: async (onLine?: (line: string) => void): Promise<void> =>
        alone(async () => {
          const { od, boot } = linked()
          if (!confirmed) throw unopened()
          const valid = holds(onPresentLink(confirmed.stamp), confirmed.sealed)
          valid()
          confirmed = null
          granted = null
          passed(await command(valid, od, boot, ['detach'], onLine), [], 'E_FLASH', 'The flash of the Echo could not be closed.')
        }),

      untouched: async (permit: Permit, onLine?: (line: string) => void): Promise<void> => {
        const own = use(permits, permit)
        return alone(async () => {
          const { od, boot, valid } = allowed(own)
          if (phase === 'writing') throw new Stop('E_STATE', 'Writing to the Echo had begun, so its settings are not the original ones any more.')
          granted = null
          await intact(own, own.stamp)
          const outcome = await command(valid, od, boot, ['access', 'check'], onLine)
          if (outcome.lines.some((line) => line.startsWith(`${SAYS}REFUSED: userdata already holds `))) {
            throw new Stop('E_FLASHSTATE', 'An earlier installation left its settings on this Echo, so the backup is not one of the original state.')
          }
          passed(outcome, [UNTOUCHED], 'E_FLASH', 'The settings on the Echo could not be checked, so nothing is written.')
          own.approval.original = true
          granted = own
        })
      },

      access: (permit: Permit, onLine?: (line: string) => void): Promise<Outcome> =>
        writing(permit, 'access', async (held, valid, od) => {
          const folder = await uploaded(valid, od, 'access', held.sealed.expected.unit)
          return { args: ['access', folder], targets: { access: { line: SETTINGS.access, full: null } } }
        }, onLine),

      provision: (permit: Permit, tar: string, onLine?: (line: string) => void): Promise<Outcome> =>
        writing(permit, 'provision', async (held, valid, od) => {
          await during(valid, () => ask(od, async () => {
            await od.remove('stage')
            await od.put('stage/api.key', bytesSource(held.sealed.expected.unit['stage/api.key']))
          }))
          return { args: ['provision', od.path('stage'), tar], targets: { provision: { line: SETTINGS.provision, full: null } } }
        }, onLine),

      baseline: (permit: Permit, tar: string, onLine?: (line: string) => void): Promise<Outcome> =>
        writing(permit, 'baseline', () => ({ args: ['baseline', tar], targets: {} }), onLine),

      write: async (permit: Permit, volume: BuildVolume, file: string, onLine?: (line: string) => void): Promise<Outcome> => {
        if (!Object.hasOwn(IMAGES, volume)) throw new Stop('E_ARGS', 'This part of the memory is not written this way.')
        return writing(permit, volume, async (held, valid) => {
          const image = await imageOf(held, volume, IMAGES[volume], valid)
          return { args: ['write', volume, file, image.sha256], targets: { [volume]: target(volume, image) } }
        }, onLine)
      },

      record: (permit: Permit, file: string, data: Bytes, onLine?: (line: string) => void): Promise<Outcome> =>
        writing(permit, 'cache', async (_, valid) => {
          const image = await during(valid, () => digestSource(bytesSource(data), capacity('cache')))
          return { args: ['write', 'cache', file, image.sha256], targets: { cache: target('cache', image) } }
        }, onLine),

      writePair: (permit: Permit, a: string, b: string, onLine?: (line: string) => void): Promise<Outcome> =>
        writing(permit, 'write-pair', async (held, valid) => {
          const [first, second] = [await imageOf(held, 'uboot_a', 'uboot_a', valid), await imageOf(held, 'uboot_b', 'uboot_b', valid)]
          return {
            args: ['write-pair', a, first.sha256, b, second.sha256],
            targets: { uboot_a: target('uboot_a', first), uboot_b: target('uboot_b', second) },
          }
        }, onLine),
    },

    finished: async (given: Accepted): Promise<void> => {
      const held = use(approvals, given)
      return alone(async () => {
        if (phase !== 'writing') throw new Stop('E_STATE', 'Nothing was being written, so nothing can be finished.')
        const valid = holds(onPresentLink(held.stamp), held.sealed)
        if (held.open.size > 0) throw unfinished([...held.open.keys()])
        if (!WRITTEN.every((name) => held.written.has(name))) throw new Stop('E_STATE', 'Not everything was written yet, so nothing can be finished.')
        await during(valid, () => note('written'))
      })
    },
  }

  return {
    session,
    end: (): Promise<void> => {
      lost = true
      voided()
      return noted.catch(() => {})
    },
  }
}

export type Gate = Awaited<ReturnType<typeof openGate>>['session']

import type { AccessFiles } from './access'
import { layout, type Entry, type Expected, type Signed } from './archive'
import { partPath } from './backup'
import { sha } from './bytes'
import { capture, type Reading, type Sealed, type Vault } from './capture'
import { identify, known, wayBack, type VerifiedBackup, type WayBack } from './identify'
import type { Manifest } from './journal'
import type { Od1, Outcome } from './od1'
import type { Plan } from './plan'
import type { Release } from './release'
import type { Source } from './store'
import { LinkLost, Stop } from './stop'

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

export type Echo = Pick<Od1, 'hello' | 'mtds' | 'nand' | 'get' | 'remove' | 'flash'>

export interface Reads {
  signed: Signed
  open: (role: string) => Promise<Source>
  draw: () => Promise<AccessFiles>
  progress?: Progress
}

export interface Evidence {
  attach: { unit: string; boot: string }
  volumes: WayBack['volumes']
  acceptance: Outcome
  restart: { boot: string; fromFlash: boolean }
}

export interface Loader {
  file: string
  sum: string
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

interface Held {
  sealed: Sealed
  stamp: Binding
}

interface Copy extends Held {
  manifest: Manifest
  release: Release
}

interface Original extends Held {
  volumes: WayBack['volumes']
}

interface Approval extends Original {
  attached: Set<string>
}

const PHASES: Phase[] = ['nothing', 'attached', 'writing', 'written']
const ORDER_HEAD = 'opendot-flash: factory rollback order: '
const ORDER = `${ORDER_HEAD}system_b, boot_b, system_a, boot_a, the saved cache, uboot_b, uboot_a, userdata`
const UNSOUND = 'opendot-flash: neither uboot_a nor uboot_b is known to be sound, do not start from the NAND before the loader steps'

export class Unsupported extends Stop {
  readonly checks: string[]
  constructor(checks: string[]) {
    super('E_DEVICE', 'This Echo is not one that this installer knows. Nothing was changed on it.')
    this.name = 'Unsupported'
    this.checks = checks
  }
}

export const phaseOf = (text: string | null): Phase => (text === null ? 'nothing' : (PHASES.find((phase) => phase === text) ?? 'writing'))

export const bound = (held: Binding, present: Binding): boolean =>
  held.sha256 === present.sha256 && held.reading === present.reading && held.fingerprint === present.fingerprint &&
  held.release === present.release && held.connection === present.connection

const blank = (connection: number): Binding => ({ sha256: null, reading: null, fingerprint: null, release: null, connection })

const outdated = (): Stop => new Stop('E_SESSION', 'This step is not valid any more. Go back to the last step that the page offers.')

const flaw = (found: Evidence, { stamp, volumes, attached }: Approval, boot: string): string | null => {
  if (found.attach.unit !== stamp.fingerprint) return 'The flash was not opened for this Echo.'
  if (!attached.has(found.attach.boot)) return 'This session did not open the flash in that start of the Echo.'
  const wanted = Object.entries(volumes)
  if (Object.keys(found.volumes).length !== wanted.length || wanted.some(([name, sum]) => found.volumes[name] !== sum)) {
    return 'The volumes on the Echo are not those of the backup.'
  }
  if (found.acceptance.code !== 0) return 'The Echo did not accept the way back.'
  if (found.acceptance.lines.filter((line) => line.startsWith(ORDER_HEAD)).join('\n') !== ORDER) {
    return 'The Echo gave another order of the way back than expected.'
  }
  if (found.acceptance.lines.includes(UNSOUND)) return 'The Echo knows no sound U-Boot for the way back.'
  if (found.restart.boot === found.attach.boot) return 'The Echo was not started again.'
  if (found.restart.boot !== boot) return 'The Echo that is connected is not in the second start.'
  return null
}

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

export const openGate = async ({ rules, record, vault }: { rules: Plan; record: SessionRecord; vault: () => Safe }) => {
  let phase = phaseOf(await record.read().catch(() => ''))
  let present = blank(0)
  let safe: Safe | null = null
  let source: { reading: Reading; release: string } | null = null
  let link: { od: Echo; boot: string } | null = null
  let lost = false
  const waiting = new Set<() => void>()
  const takens = new WeakMap<object, Held>()
  const copies = new WeakMap<object, Copy>()
  const originals = new WeakMap<object, Original>()
  const approvals = new WeakMap<object, Approval>()
  const permits = new WeakMap<object, Held>()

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

  const holds = (ticket: Binding, sealed: Sealed) => (): void => {
    connected(ticket.connection)
    if (!bound(ticket, present) || sealed.stale()) throw outdated()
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

  const sealing = async (reading: Reading, unit: AccessFiles, valid: () => void, release: string): Promise<Taken> => {
    const sealed = await during(valid, () => reading.seal(unit))
    present = { ...present, reading: sealed.reading, release }
    return mint(takens, { sealed, stamp: present })
  }

  const pieces = async ({ sealed, manifest, release }: Copy): Promise<VerifiedBackup> => {
    const held = safe as Safe
    const file = await held.file()
    const { json, signature } = sealed.expected.signed
    const { entries } = layout(rules, manifest.mtds, release, json.length, signature.length)
    return {
      manifest,
      piece: async (mtd, index) => {
        const { data, size } = entries.find((entry) => entry.name === partPath({ mtd, index })) as Entry
        try {
          return new Uint8Array(await file.slice(data, data + size).arrayBuffer())
        } catch {
          held.drop()
          throw new Stop('E_DISK', 'The storage of the browser was lost.')
        }
      },
    }
  }

  const note = async (next: Phase): Promise<void> => {
    try {
      await record.write(next)
    } catch {
      throw new Stop('E_DISK', 'The storage of the browser could not keep a note of this step, so it was not done.')
    }
    phase = next
  }

  const command = async (held: Held, ticket: Binding, next: Phase | null, args: string[], onLine?: (line: string) => void): Promise<Outcome> => {
    const valid = holds(ticket, held.sealed)
    if (phase === 'written') throw new Stop('E_STATE', 'Everything was written. Nothing more is written to the Echo.')
    const { od } = linked()
    if (next !== null) await during(valid, () => note(next))
    try {
      return await during(valid, () => od.flash(args, onLine, valid))
    } catch (error) {
      if (error instanceof LinkLost && ticket.connection === present.connection) disconnected()
      throw error
    }
  }

  const writing = (permit: Permit, args: string[], onLine?: (line: string) => void): Promise<Outcome> => {
    const held = use(permits, permit)
    return command(held, held.stamp, 'writing', args, onLine)
  }

  const session = {
    phase: (): Phase => phase,

    connect: async (od: Echo): Promise<void> => {
      disconnected()
      const { connection } = present
      const { boot } = await during(() => connected(connection), () => od.hello())
      link = { od, boot }
    },

    disconnected,

    flashStarted: voided,

    read: async ({ signed, open, draw, progress }: Reads): Promise<Taken> => {
      alive()
      installing()
      const { od, boot } = linked()
      voided()
      const mine = vault()
      safe = mine
      const at = present
      const valid = (): void => {
        connected(at.connection)
        if (present !== at) throw outdated()
      }
      try {
        const reading = await during(valid, () => capture({ rules, od, boot, vault: mine, signed, open, progress }))
        const unit = reading.former ?? (await during(valid, draw))
        const release = sha(signed.json)
        const taken = await sealing(reading, unit, valid, release)
        source = { reading, release }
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
      const { reading, release } = source
      present = { ...present, sha256: null, fingerprint: null }
      const at = present
      changed()
      const valid = (): void => {
        alive()
        if (present !== at) throw outdated()
      }
      return sealing(reading, unit, valid, release)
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
        const { volumes } = await wayBack(backup, identity)
        return { fingerprint: identity.fingerprint, volumes }
      })
      present = { ...present, fingerprint: found.fingerprint }
      return mint(originals, { sealed: held.sealed, stamp: present, volumes: found.volumes })
    },

    saved: async (recognised: Recognised): Promise<Blob> => {
      const held = use(originals, recognised)
      return during(holds(onPresentLink(held.stamp), held.sealed), () => (safe as Safe).file())
    },

    accept: async (recognised: Recognised, file: Blob, progress?: Progress): Promise<Accepted> => {
      const held = use(originals, recognised)
      const differs = (): Stop => new Stop('E_FILE', 'This is not the saved backup. Choose the file again, or save it again.')
      if (file.size !== held.sealed.size) throw differs()
      const { sha256 } = await during(holds(onPresentLink(held.stamp), held.sealed), () => (safe as Safe).digest(file, progress))
      if (sha256 !== held.stamp.sha256 || file.size !== held.sealed.size) throw differs()
      return mint(approvals, { ...held, attached: new Set<string>() })
    },

    permit: async (accepted: Accepted, collect: () => Promise<Evidence>): Promise<Permit> => {
      const held = use(approvals, accepted)
      const ticket = onPresentLink(held.stamp)
      const { boot } = linked()
      const found = await during(holds(ticket, held.sealed), collect)
      if (found.restart.fromFlash !== false) {
        voided()
        throw new Stop('E_STATE', 'A start from the memory of the Echo was possible, so everything has to be read again.')
      }
      const why = flaw(found, held, boot)
      if (why !== null) throw new Stop('E_STATE', why)
      return mint(permits, { sealed: held.sealed, stamp: ticket })
    },

    echo: {
      attach: async (accepted: Accepted, onLine?: (line: string) => void): Promise<Outcome> => {
        const held = use(approvals, accepted)
        const { boot } = linked()
        const next = phase === 'nothing' ? 'attached' : null
        const outcome = await command(held, onPresentLink(held.stamp), next, ['attach', held.stamp.fingerprint as string], onLine)
        if (outcome.code === 0) held.attached.add(boot)
        return outcome
      },

      provision: async (permit: Permit, stage: string, tar: string, onLine?: (line: string) => void): Promise<Outcome> =>
        writing(permit, ['provision', stage, tar], onLine),

      write: async (permit: Permit, volume: string, file: string, sum: string, onLine?: (line: string) => void): Promise<Outcome> =>
        writing(permit, ['write', volume, file, sum], onLine),

      writePair: async (permit: Permit, a: Loader, b: Loader, onLine?: (line: string) => void): Promise<Outcome> =>
        writing(permit, ['write-pair', a.file, a.sum, b.file, b.sum], onLine),
    },

    finished: async (): Promise<void> => {
      if (phase !== 'writing') throw new Stop('E_STATE', 'Nothing was being written, so nothing can be finished.')
      await during(alive, () => note('written'))
    },
  }

  return {
    session,
    end: (): void => {
      lost = true
      voided()
    },
  }
}

export type Gate = Awaited<ReturnType<typeof openGate>>['session']

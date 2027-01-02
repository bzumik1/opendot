import { expect } from 'vitest'
import type { AccessFiles } from '../src/core/access'
import { concat, sha, type Bytes } from '../src/core/bytes'
import type { Permit, Phase } from '../src/core/gate'
import { FIT, SYSTEM } from '../src/core/package'
import type { LockEnvironment } from '../src/host/guard'
import { chosenFile, droppedFile } from '../src/host/chosen'
import { openSession } from '../src/host/session'
import { openVault, type PrivateVault } from '../src/host/vault'
import { keeper } from '../src/host/vault.worker'
import { noise, signedRelease, unitFiles, type Signature } from './archive'
import { knownEcho, knownSoft, type KnownEcho } from './known-echo'
import { OTHER_BOOT, releaseFiles, type Command, type SoftEcho } from './vault'
import { channelTo, fakeShelf, type FakeShelf } from './vault-shelf'

export const signature = signedRelease()
export const unit = unitFiles()
export const whole = knownEcho()

const CAPACITY = 258048
const imageOf = (data: Bytes) => {
  const full = concat(data, new Uint8Array(Math.max(0, CAPACITY - data.length)).fill(0xff))
  return { bytes: data.length, sha256: sha(data), full: sha(full) }
}
const ofRelease = (role: string) => imageOf(signature.files.get(role) as Bytes)

export const SUM = 'a'.repeat(64)
export const RECORDS = [noise(4000, 7), noise(4000, 8)] as const
export const IMAGE = ofRelease(SYSTEM)
export const BOOT_IMAGE = ofRelease(FIT)
export const RECORD_IMAGES = [imageOf(RECORDS[0]), imageOf(RECORDS[1])] as const
export const LOADERS = [ofRelease('uboot_a'), ofRelease('uboot_b')] as const
export const PAIR = ['image-a', 'image-b'] as const
export const PAIR_SENT = `image-a ${LOADERS[0].sha256} image-b ${LOADERS[1].sha256}`

export const deferred = () => {
  let open = (): void => {}
  const closed = new Promise<void>((resolve) => {
    open = resolve
  })
  return { closed, open }
}

export const tick = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0))

export const soon = (outcome: Promise<unknown>): Promise<unknown> =>
  Promise.race([outcome, new Promise((resolve) => setTimeout(resolve, 5000, 'still waiting'))])

export const outcomeOf = (work: Promise<unknown>): Promise<string> =>
  work.then(() => 'passed', (error: { code?: string }) => error.code ?? 'error')

export const lockWorld = () => {
  let holder: ((error: unknown) => void) | null = null
  return {
    steal: async (): Promise<void> => {
      holder?.(new DOMException('stolen', 'AbortError'))
      holder = null
      await tick()
    },
    held: (): boolean => holder !== null,
    request: (_name: string, _options: unknown, run: (lock: object | null) => Promise<void> | void) =>
      new Promise<void>((resolve, reject) => {
        if (holder) {
          void Promise.resolve(run(null)).then(() => resolve())
          return
        }
        holder = reject
        void Promise.resolve(run({})).then(() => {
          if (holder === reject) holder = null
          resolve()
        })
      }),
  }
}

export const memory = (initial: string | null = null) => {
  const record = {
    text: initial,
    writes: [] as Phase[],
    broken: false,
    hold: null as { reached: () => void; closed: Promise<void> } | null,
    read: async () => record.text,
    write: async (phase: Phase) => {
      const held = record.hold
      record.hold = null
      held?.reached()
      await held?.closed
      if (record.broken) throw new DOMException('full', 'QuotaExceededError')
      record.text = phase
      record.writes.push(phase)
    },
  }
  return record
}

export type Hook = (call: () => unknown, ...args: unknown[]) => unknown

export const vaultsOf = (shelf: FakeShelf, echo: KnownEcho) => {
  const made: PrivateVault[] = []
  const on: Partial<Record<keyof PrivateVault, Hook>> = {}
  return {
    made,
    on,
    last: (): PrivateVault => made.at(-1) as PrivateVault,
    open: (): PrivateVault => {
      const real = openVault(() => {
        const view = shelf.view()
        return channelTo(keeper(view, echo.rules), view.release)
      })
      const vault = new Proxy(real, {
        get: (target, key) => (...args: unknown[]) => {
          const call = () => (target as unknown as Record<string | symbol, (...given: unknown[]) => unknown>)[key]!(...args)
          const hook = on[key as keyof PrivateVault]
          return hook ? hook(call, ...args) : call()
        },
      }) as PrivateVault
      made.push(vault)
      return vault
    },
  }
}

export const flashed = (soft: SoftEcho): string[] => soft.asked.filter(({ name }) => name === 'flash').map(({ words }) => words.slice(1).join(' '))

export const named = (soft: SoftEcho): string[] => flashed(soft).map((line) => line.split(' ').slice(0, line.startsWith('rollback') || line.startsWith('verify') ? 2 : 1).join(' '))

class FileInput extends EventTarget {
  readonly type = 'file'
  readonly files: Blob[]
  constructor(files: Blob[]) {
    super()
    this.files = files
  }
}

export const picking = (...files: Blob[]): Event => {
  const input = new FileInput(files)
  let seen = new Event('change')
  input.addEventListener('change', (event) => {
    seen = event
  })
  input.dispatchEvent(seen)
  return seen
}

export const dropping = (...files: Blob[]): Event => Object.assign(new Event('drop'), { dataTransfer: { files } })

export const chosen = async (file: Blob, name = 'saved.tar') => chosenFile(picking(new File([await file.arrayBuffer()], name)))

export const dropped = async (file: Blob) => droppedFile(dropping(new File([await file.arrayBuffer()], 'saved.tar')))

interface Setup {
  echo?: KnownEcho
  journal?: string | null
  shelf?: FakeShelf
}

export const emptyShelf = fakeShelf

let finished: Promise<[string, Bytes][]> | null = null

const make = async ({ echo = whole, journal = null, shelf = fakeShelf() }: Setup) => {
  const record = memory(journal)
  const locks = lockWorld()
  const store = vaultsOf(shelf, echo)
  const env: LockEnvironment = { navigator: { locks } }
  const saved: { file: Blob; name: string }[] = []
  const saving = { wait: null as Promise<void> | null }
  const download = (file: Blob, name: string): Promise<void> | null => {
    saved.push({ file, name })
    return saving.wait
  }
  const session = await openSession(env, { rules: echo.rules, record, vault: store.open, download })
  const flasher = knownSoft(echo)
  for (const { sha256, ...image } of [IMAGE, BOOT_IMAGE, ...RECORD_IMAGES, ...LOADERS]) flasher.state.images.set(sha256, image)
  await session.connect(flasher.soft.od)
  return { echo, shelf, record, locks, store, env, saved, saving, download, session, od: flasher.soft.od, ...flasher }
}

export type Rig = Awaited<ReturnType<typeof make>>

export const taking = (r: Rig, draw: () => Promise<AccessFiles> = async () => unit, signed: Signature = signature) =>
  r.session.read({ signed: signed.signed, open: releaseFiles(signed), draw })

export const takingAgain = (r: Rig) => {
  r.state.attached = false
  return taking(r)
}

const finishedShelf = async (): Promise<FakeShelf> => {
  finished ??= (async () => {
    const r = await make({})
    await taking(r)
    await r.session.close()
    return [...r.shelf.files].map(([name, { data }]) => [name, data.slice()] as [string, Bytes])
  })()
  const shelf = fakeShelf()
  for (const [name, data] of await finished) shelf.files.set(name, { data: data.slice() })
  return shelf
}

export const rig = async (setup: Setup = {}): Promise<Rig> => make({ ...setup, shelf: setup.shelf ?? (await finishedShelf()) })

export const copying = async (r: Rig) => r.session.check(await taking(r))

export const recognising = async (r: Rig) => r.session.recognise(await copying(r))

export const showing = async (r: Rig) => {
  const recognised = await recognising(r)
  await r.session.save(recognised)
  return { recognised, file: (r.saved.at(-1) as { file: Blob }).file }
}

export const accepting = async (r: Rig) => {
  const shown = await showing(r)
  return { ...shown, accepted: await r.session.accept(shown.recognised, await chosen(shown.file)) }
}

export const opening = async (r: Rig) => {
  const shown = await accepting(r)
  await r.session.echo.attach(shown.accepted)
  return shown
}

export const proving = async (r: Rig) => {
  const shown = await opening(r)
  await r.session.acceptWayBack(shown.accepted, r.upload)
  return shown
}

export const restarted = async (r: Rig, boot = OTHER_BOOT): Promise<void> => {
  r.restart(boot)
  await r.session.connect(r.od, true)
}

export const reopening = async (r: Rig) => {
  const shown = await proving(r)
  await restarted(r)
  await r.session.echo.attach(shown.accepted)
  return shown
}

export const permitting = async (r: Rig) => {
  const shown = await reopening(r)
  const permit = await r.session.permit(shown.accepted)
  await r.session.echo.untouched(permit)
  return { ...shown, permit }
}

export const setting = async (r: Rig, permit: Permit): Promise<void> => {
  await r.session.echo.access(permit)
  await r.session.echo.provision(permit, 'saved.tar')
}

export const ready = async (r: Rig) => {
  const shown = await permitting(r)
  await setting(r, shown.permit)
  return shown
}

export const slot = async (r: Rig, permit: Permit, name: 'a' | 'b', record: Bytes): Promise<void> => {
  await r.session.echo.write(permit, `system_${name}`, 'image')
  await r.session.echo.write(permit, `boot_${name}`, 'image')
  await r.session.echo.record(permit, 'image', record)
}

export const writingAll = async (r: Rig, permit: Permit): Promise<void> => {
  await setting(r, permit)
  await slot(r, permit, 'b', RECORDS[0])
  await slot(r, permit, 'a', RECORDS[1])
  await r.session.echo.writePair(permit, ...PAIR)
}

export const refused = async (work: Promise<unknown>, code: string, message?: string | RegExp): Promise<void> => {
  await expect(work).rejects.toMatchObject({ code, ...(message ? { message: expect.stringMatching(message) } : {}) })
}

export const sending = async (r: Rig, work: () => Promise<unknown>, sent: string[], code: string, message?: string | RegExp): Promise<void> => {
  const before = named(r.soft).length
  await refused(work(), code, message)
  expect(named(r.soft).slice(before)).toEqual(sent)
}

export const silent = (r: Rig, work: () => Promise<unknown>, code: string, message?: string | RegExp): Promise<void> =>
  sending(r, work, [], code, message)

export interface Held {
  reached: Promise<void>
  release: () => void
}

export const heldVault = (r: Rig, method: keyof PrivateVault): Held => {
  const reached = deferred()
  const held = deferred()
  r.store.on[method] = async (call) => {
    delete r.store.on[method]
    reached.open()
    await held.closed
    return call()
  }
  return { reached: reached.closed, release: held.open }
}

export const heldEcho = (r: Rig, wanted: (command: Command) => boolean): Held => {
  const reached = deferred()
  const held = deferred()
  r.soft.before = (command) => {
    if (!wanted(command)) return
    r.soft.before = () => {}
    reached.open()
    return held.closed
  }
  return { reached: reached.closed, release: held.open }
}

export const heldRecord = (r: Rig): Held => {
  const reached = deferred()
  const held = deferred()
  r.record.hold = { reached: reached.open, closed: held.closed }
  return { reached: reached.closed, release: held.open }
}

export const heldAnswer = <T>(value: () => T | Promise<T>): Held & { ask: () => Promise<T> } => {
  const reached = deferred()
  const held = deferred()
  return {
    reached: reached.closed,
    release: held.open,
    ask: async () => {
      reached.open()
      await held.closed
      return value()
    },
  }
}

export const job = (name: string, word?: string) => (command: Command): boolean =>
  command.name === 'flash' && command.words[1] === name && (word === undefined || command.words[2] === word)

export const asks = (name: string) => (command: Command): boolean => command.name === name

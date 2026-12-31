import { expect } from 'vitest'
import type { AccessFiles } from '../src/core/access'
import type { Bytes } from '../src/core/bytes'
import type { Permit, Phase } from '../src/core/gate'
import { FIT, SYSTEM } from '../src/core/package'
import type { LockEnvironment } from '../src/host/guard'
import { chosenFile, droppedFile } from '../src/host/chosen'
import { openSession } from '../src/host/session'
import { openVault, type PrivateVault } from '../src/host/vault'
import { keeper } from '../src/host/vault.worker'
import { signedRelease, unitFiles, type Signature } from './archive'
import { knownEcho, knownSoft, type KnownEcho } from './known-echo'
import { OTHER_BOOT, releaseFiles, type Command, type SoftEcho } from './vault'
import { channelTo, fakeShelf, type FakeShelf } from './vault-shelf'

export const signature = signedRelease()
export const unit = unitFiles()
export const whole = knownEcho()
export const SUM = 'a'.repeat(64)

const ofRelease = (role: string): string => signature.release.files.find((file) => file.role === role)?.sha256 as string
const imageOf = (sha256: string) => ({ bytes: 258048, sha256, full: sha256 })

export const IMAGE = imageOf(ofRelease(SYSTEM))
export const BOOT_IMAGE = imageOf(ofRelease(FIT))
export const RECORD_IMAGE = imageOf(SUM)
export const PAIR = [{ file: 'image-a', sum: ofRelease('uboot_a') }, { file: 'image-b', sum: ofRelease('uboot_b') }] as const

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
  return { ...shown, permit: await r.session.permit(shown.accepted) }
}

export const writingAll = async (r: Rig, permit: Permit): Promise<void> => {
  for (const [name, image] of [['system_b', IMAGE], ['boot_b', BOOT_IMAGE], ['system_a', IMAGE], ['boot_a', BOOT_IMAGE], ['cache', RECORD_IMAGE]] as const) {
    await r.session.echo.write(permit, name, 'image', image)
  }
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

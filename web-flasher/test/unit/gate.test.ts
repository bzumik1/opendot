import { beforeAll, describe, expect, test, vi } from 'vitest'
import type { AccessFiles } from '../../src/core/access'
import { concat, sha, type Bytes } from '../../src/core/bytes'
import { capture } from '../../src/core/capture'
import {
  bound, phaseOf, Unsupported, type Accepted, type Binding, type Evidence, type Phase, type SessionRecord,
} from '../../src/core/gate'
import { LinkLost, Stop } from '../../src/core/stop'
import type { LockEnvironment } from '../../src/host/guard'
import { openSession, privateRecord, type Session } from '../../src/host/session'
import { openVault, type PrivateVault } from '../../src/host/vault'
import { keeper } from '../../src/host/vault.worker'
import { signedRelease, unitFiles, type Signature } from '../../testkit/archive'
import { knownEcho, knownSoft, type KnownEcho } from '../../testkit/known-echo'
import { BOOT, OTHER_BOOT, releaseFiles, type SoftEcho } from '../../testkit/vault'
import { channelTo, fakeShelf, type FakeShelf } from '../../testkit/vault-shelf'

vi.mock('../../shared/plan.json', async (original) => {
  const { default: plan } = await original<{ default: typeof import('../../shared/plan.json') }>()
  const small: Record<string, number> = { boot_a: 2, boot_b: 2, system_a: 3, system_b: 3, cache: 3, userdata: 2 }
  return { default: { ...plan, volumes: plan.volumes.map((volume) => ({ ...volume, lebs: small[volume.name] ?? volume.lebs })) } }
})

const THIRD_BOOT = '22222222-2222-4222-8222-222222222222'
const ORDER = 'opendot-flash: factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, uboot_b, uboot_a, userdata'
const SWAPPED = 'opendot-flash: factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, uboot_a, uboot_b, userdata'
const UNSOUND = 'opendot-flash: neither uboot_a nor uboot_b is known to be sound, do not start from the NAND before the loader steps'
const SUM = 'a'.repeat(64)

let signature: Signature
let unit: AccessFiles
let whole: KnownEcho

beforeAll(() => {
  signature = signedRelease()
  unit = unitFiles()
  whole = knownEcho()
})

const deferred = () => {
  let open = (): void => {}
  const closed = new Promise<void>((resolve) => {
    open = resolve
  })
  return { closed, open }
}

const tick = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0))

const soon = (outcome: Promise<unknown>): Promise<unknown> =>
  Promise.race([outcome, new Promise((resolve) => setTimeout(resolve, 5000, 'still waiting'))])

const lockWorld = () => {
  let holder: ((error: unknown) => void) | null = null
  return {
    steal: async (): Promise<void> => {
      holder?.(new DOMException('stolen', 'AbortError'))
      holder = null
      await tick()
    },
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

const memory = (initial: string | null = null) => {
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

type Hook = (call: () => unknown, ...args: unknown[]) => unknown

const vaultsOf = (shelf: FakeShelf, echo: KnownEcho) => {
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

const flashed = (soft: SoftEcho): string[] => soft.asked.filter(({ name }) => name === 'flash').map(({ words }) => words.slice(1).join(' '))

interface Setup {
  echo?: KnownEcho
  journal?: string | null
  shelf?: FakeShelf
}

const rig = async ({ echo = whole, journal = null, shelf = fakeShelf() }: Setup = {}) => {
  const record = memory(journal)
  const locks = lockWorld()
  const store = vaultsOf(shelf, echo)
  const env: LockEnvironment = { navigator: { locks } }
  const session = await openSession(env, { rules: echo.rules, record, vault: store.open })
  const { soft, state } = knownSoft(echo)
  await session.connect(soft.od)
  return { echo, shelf, record, locks, store, env, session, soft, state }
}

type Rig = Awaited<ReturnType<typeof rig>>

const taking = (r: Rig, draw: () => Promise<AccessFiles> = async () => unit, signed: Signature = signature) =>
  r.session.read({ signed: signed.signed, open: releaseFiles(signed), draw })

const copying = async (r: Rig) => r.session.check(await taking(r))

const recognising = async (r: Rig) => r.session.recognise(await copying(r))

const showing = async (r: Rig) => {
  const recognised = await recognising(r)
  return { recognised, file: await r.session.saved(recognised) }
}

const accepting = async (r: Rig) => {
  const shown = await showing(r)
  return { ...shown, accepted: await r.session.accept(shown.recognised, shown.file) }
}

const restarted = async (r: Rig, boot = OTHER_BOOT): Promise<void> => {
  r.state.boot = boot
  await r.session.connect(r.soft.od)
}

const evidence = (r: Rig, change: (found: Evidence) => void = () => {}): Evidence => {
  const found: Evidence = {
    attach: { unit: r.echo.fingerprint, boot: BOOT },
    volumes: { ...r.echo.volumes },
    acceptance: { code: 0, lines: ['opendot-flash: loader: no slot stamp', ORDER] },
    restart: { boot: OTHER_BOOT, fromFlash: false },
  }
  change(found)
  return found
}

const prepared = async (r: Rig) => {
  const shown = await accepting(r)
  await r.session.echo.attach(shown.accepted)
  await restarted(r)
  return shown
}

const permitting = async (r: Rig) => {
  const shown = await prepared(r)
  return { ...shown, permit: await r.session.permit(shown.accepted, async () => evidence(r)) }
}

const refused = async (work: Promise<unknown>, code: string, message?: string | RegExp): Promise<void> => {
  await expect(work).rejects.toMatchObject({ code, ...(message ? { message: expect.stringMatching(message) } : {}) })
}

const silent = async (r: Rig, work: () => Promise<unknown>, code: string, message?: string | RegExp): Promise<void> => {
  const before = flashed(r.soft)
  await refused(work(), code, message)
  expect(flashed(r.soft)).toEqual(before)
}

const bytes = async (file: Blob): Promise<Bytes> => new Uint8Array(await file.arrayBuffer())

const flipped = (data: Bytes, at: number): Blob => {
  const out = data.slice()
  out[at] = (out[at] as number) ^ 1
  return new Blob([out])
}

describe('the whole way through the gate', () => {
  test('passes every step and sends only the commands of the reviewed program, each after its note', async () => {
    const r = await rig()
    const noted: [string, string | null][] = []
    r.soft.before = (command) => {
      if (command.name === 'flash') noted.push([command.words[1] as string, r.record.text])
    }
    const { permit, accepted } = await permitting(r)
    await r.session.echo.attach(accepted)
    expect(await r.session.echo.provision(permit, 'stage', 'saved.tar')).toEqual({ code: 0, lines: [] })
    await r.session.echo.write(permit, 'system_b', 'image', SUM)
    await r.session.echo.writePair(permit, { file: 'image-a', sum: SUM }, { file: 'image-b', sum: 'b'.repeat(64) })
    expect(flashed(r.soft)).toEqual([
      `attach ${r.echo.fingerprint}`,
      `attach ${r.echo.fingerprint}`,
      'provision stage saved.tar',
      `write system_b image ${SUM}`,
      `write-pair image-a ${SUM} image-b ${'b'.repeat(64)}`,
    ])
    expect(noted).toEqual([['attach', 'attached'], ['attach', 'attached'], ['provision', 'writing'], ['write', 'writing'], ['write-pair', 'writing']])
    await r.session.finished()
    expect(r.record.text).toBe('written')
    expect(r.session.phase()).toBe('written')
  })

  test('sends nothing before the file was shown, and the reading sends no command that attaches or writes', async () => {
    const r = await rig()
    const { recognised, file } = await showing(r)
    expect(flashed(r.soft)).toEqual([])
    expect(r.record.writes).toEqual([])
    expect((await bytes(file)).length).toBe(r.shelf.bytes('backup.tar').length)
    await r.session.accept(recognised, file)
    expect(flashed(r.soft)).toEqual([])
    expect(r.record.writes).toEqual([])
  })

  test('the reading number, the hash, the release and the Echo of a proof are not to be seen or built', async () => {
    const r = await rig()
    const taken = await taking(r)
    const copied = await r.session.check(taken)
    const recognised = await r.session.recognise(copied)
    const accepted = await r.session.accept(recognised, await r.session.saved(recognised))
    for (const made of [taken, copied, recognised, accepted] as object[]) {
      expect(Object.isFrozen(made)).toBe(true)
      expect(Object.keys(made)).toEqual([])
      expect(JSON.stringify(made)).toBe('{}')
    }
  })
})

describe('the binding', () => {
  const held: Binding = { sha256: 'a', reading: 'b', fingerprint: 'c', release: 'd', connection: 1 }

  test('counts each of the five values', () => {
    expect(bound(held, { ...held })).toBe(true)
    for (const [key, value] of Object.entries(held)) {
      expect(bound(held, { ...held, [key]: typeof value === 'number' ? value + 1 : 'x' }), key).toBe(false)
      expect(bound(held, { ...held, [key]: null }), key).toBe(false)
    }
  })

  test('a journal text is one of the four words, nothing, or counts as writing', () => {
    expect(phaseOf(null)).toBe('nothing')
    for (const word of ['nothing', 'attached', 'writing', 'written'] as const) expect(phaseOf(word)).toBe(word)
    for (const other of ['', 'Nothing', 'nothing\n', 'attached writing', '{"phase":"nothing"}']) expect(phaseOf(other)).toBe('writing')
  })
})

describe('a step cannot be skipped', () => {
  type Use = (r: Rig, given: never) => Promise<unknown>

  const uses: [string, Use][] = [
    ['check', (r, given) => r.session.check(given)],
    ['recognise', (r, given) => r.session.recognise(given)],
    ['saved', (r, given) => r.session.saved(given)],
    ['accept', (r, given) => r.session.accept(given, new Blob([]))],
    ['permit', (r, given) => r.session.permit(given, async () => evidence(r))],
    ['attach', (r, given) => r.session.echo.attach(given)],
    ['provision', (r, given) => r.session.echo.provision(given, 'stage', 'saved.tar')],
    ['write', (r, given) => r.session.echo.write(given, 'system_b', 'image', SUM)],
    ['writePair', (r, given) => r.session.echo.writePair(given, { file: 'a', sum: SUM }, { file: 'b', sum: SUM })],
  ]

  test('nothing, a hand-made object, a clone, a text round trip and a proof of another kind are refused everywhere', async () => {
    const r = await rig()
    const { recognised, accepted, permit } = await permitting(r)
    const taken = await taking(r)
    const before = flashed(r.soft)
    for (const [name, use] of uses) {
      const own = { check: taken, saved: recognised, accept: recognised, permit: accepted, attach: accepted }[name] ?? permit
      const wrong = name === 'attach' || name === 'permit' ? permit : accepted
      for (const given of [undefined, {}, Object.freeze({}), 'proof', structuredClone(own), JSON.parse(JSON.stringify(own)), wrong]) {
        await refused(use(r, given as never), 'E_SESSION', /not passed in this session/)
      }
    }
    expect(flashed(r.soft)).toEqual(before)
  })

  test('a step is not passed a second time from a proof whose values are not the present ones any more', async () => {
    const r = await rig()
    const taken = await taking(r)
    const copied = await r.session.check(taken)
    await refused(r.session.check(taken), 'E_SESSION', /not valid any more/)
    await r.session.recognise(copied)
    await refused(r.session.recognise(copied), 'E_SESSION', /not valid any more/)
  })

  test('the proof of the step before is not the proof of this step', async () => {
    const r = await rig()
    const taken = await taking(r)
    await refused(r.session.recognise(taken as never), 'E_SESSION')
    const copied = await r.session.check(taken)
    await refused(r.session.saved(copied as never), 'E_SESSION')
    await refused(r.session.accept(copied as never, new Blob([])), 'E_SESSION')
    const recognised = await r.session.recognise(copied)
    await silent(r, () => r.session.echo.attach(recognised as never), 'E_SESSION')
    await silent(r, () => r.session.permit(recognised as never, async () => evidence(r)), 'E_SESSION')
    const accepted = await r.session.accept(recognised, await r.session.saved(recognised))
    await silent(r, () => r.session.echo.write(accepted as never, 'system_b', 'image', SUM), 'E_SESSION')
  })

  test('a proof of another session is refused, also with the same Echo, file and release', async () => {
    const shelf = fakeShelf()
    const first = await rig({ shelf })
    const taken = await taking(first)
    const other = await rig()
    const theirs = await permitting(other)
    const mine = await permitting(first)
    await refused(first.session.check(taken as never), 'E_SESSION')
    await silent(first, () => first.session.echo.attach(theirs.accepted), 'E_SESSION', /not passed/)
    await silent(first, () => first.session.echo.write(theirs.permit, 'system_b', 'image', SUM), 'E_SESSION', /not passed/)
    await first.session.echo.write(mine.permit, 'system_b', 'image', SUM)
  })
})

type Using = () => Promise<unknown>

const STAGES: Record<string, (r: Rig) => Promise<Using>> = {
  check: async (r) => {
    const taken = await taking(r)
    return () => r.session.check(taken)
  },
  recognise: async (r) => {
    const copied = await copying(r)
    return () => r.session.recognise(copied)
  },
  saved: async (r) => {
    const recognised = await recognising(r)
    return () => r.session.saved(recognised)
  },
  accept: async (r) => {
    const { recognised, file } = await showing(r)
    return () => r.session.accept(recognised, file)
  },
  attach: async (r) => {
    const { accepted } = await accepting(r)
    return () => r.session.echo.attach(accepted)
  },
  permit: async (r) => {
    const { accepted } = await prepared(r)
    return () => r.session.permit(accepted, async () => evidence(r))
  },
  provision: async (r) => {
    const { permit } = await permitting(r)
    return () => r.session.echo.provision(permit, 'stage', 'saved.tar')
  },
  write: async (r) => {
    const { permit } = await permitting(r)
    return () => r.session.echo.write(permit, 'system_b', 'image', SUM)
  },
  writePair: async (r) => {
    const { permit } = await permitting(r)
    return () => r.session.echo.writePair(permit, { file: 'a', sum: SUM }, { file: 'b', sum: SUM })
  },
}

const external = async (r: Rig): Promise<void> => {
  const vault = r.store.last()
  await capture({ rules: r.echo.rules, od: knownSoft(r.echo).soft.od, boot: BOOT, vault, signed: signature.signed, open: releaseFiles(signature) })
  await vault.close()
}

interface Happening {
  happen: (r: Rig) => unknown
  code: string
  keeps?: string[]
}

const LOCAL = ['check', 'recognise', 'saved', 'accept']

const EVENTS: Record<string, Happening> = {
  'the connection was lost': { happen: (r) => r.session.disconnected(), code: 'E_LINK', keeps: LOCAL },
  'the connection was lost and came back': {
    happen: async (r) => {
      r.session.disconnected()
      await r.session.connect(r.soft.od)
    },
    code: 'E_LINK',
    keeps: [...LOCAL, 'attach', 'permit'],
  },
  'a start from the flash was possible': { happen: (r) => r.session.flashStarted(), code: 'E_SESSION' },
  'the lock was lost': { happen: (r) => r.locks.steal(), code: 'E_TAB' },
  'the session was closed': { happen: (r) => r.session.close(), code: 'E_TAB' },
  'the vault failed': {
    happen: async (r) => {
      r.shelf.fail = (operation) => (operation.kind === 'file' ? 'NotReadableError' : null)
      await expect(r.store.last().size()).rejects.toMatchObject({ code: 'E_DISK' })
      r.shelf.fail = () => null
    },
    code: 'E_SESSION',
  },
  'the file was sealed again': { happen: (r) => r.session.reseal(unitFiles(2)), code: 'E_SESSION' },
  'a newer reading began': { happen: (r) => taking(r), code: 'E_SESSION' },
  'a newer capture used the vault': { happen: external, code: 'E_SESSION' },
}

describe.each(Object.entries(EVENTS))('after %s', (_, { happen, code, keeps = [] }) => {
  test.each(Object.keys(STAGES))('the step %s', async (stage) => {
    const r = await rig()
    const use = await (STAGES[stage] as (r: Rig) => Promise<Using>)(r)
    await happen(r)
    if (keeps.includes(stage)) await use()
    else await silent(r, use, code)
  })
})

describe('after a reload', () => {
  test('nothing that was in memory is there, and the journal gives none of it back', async () => {
    const shelf = fakeShelf()
    const first = await rig({ shelf })
    const { accepted, permit, recognised } = await permitting(first)
    first.session.close()
    const next = await rig({ shelf, journal: first.record.text })
    expect(next.session.phase()).toBe('attached')
    await refused(next.session.saved(recognised), 'E_SESSION')
    await silent(next, () => next.session.echo.attach(accepted), 'E_SESSION')
    await silent(next, () => next.session.echo.write(permit, 'system_b', 'image', SUM), 'E_SESSION')
    await refused(next.session.reseal(unit), 'E_SESSION')
    expect(flashed(next.soft)).toEqual([])
  })
})

interface Point {
  begin: (r: Rig) => Promise<{ work: Promise<unknown>; reached: Promise<void>; release: () => void }>
  events?: string[]
  codes?: Record<string, string>
}

const heldVault = (r: Rig, method: keyof PrivateVault) => {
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

const heldEcho = (r: Rig, name: string) => {
  const reached = deferred()
  const held = deferred()
  r.soft.before = (command) => {
    if (command.name !== name) return
    r.soft.before = () => {}
    reached.open()
    return held.closed
  }
  return { reached: reached.closed, release: held.open }
}

const heldRecord = (r: Rig) => {
  const reached = deferred()
  const held = deferred()
  r.record.hold = { reached: reached.open, closed: held.closed }
  return { reached: reached.closed, release: held.open }
}

const heldAnswer = <T>(value: () => T) => {
  const reached = deferred()
  const held = deferred()
  return {
    reached: reached.closed,
    release: held.open,
    ask: async (): Promise<T> => {
      reached.open()
      await held.closed
      return value()
    },
  }
}

const sending = (stage: 'attach' | 'write', hold: (r: Rig) => { reached: Promise<void>; release: () => void }): Point => ({
  begin: async (r) => {
    const use = await (STAGES[stage] as (r: Rig) => Promise<Using>)(r)
    const held = hold(r)
    return { work: use(), ...held }
  },
})

const staged = (stage: string, method: keyof PrivateVault): Point => ({
  begin: async (r) => {
    const use = await (STAGES[stage] as (r: Rig) => Promise<Using>)(r)
    const held = heldVault(r, method)
    return { work: use(), ...held }
  },
})

const reading = (hold: (r: Rig) => { reached: Promise<void>; release: () => void }): Point => ({
  begin: async (r) => {
    const held = hold(r)
    return { work: taking(r), ...held }
  },
})

const POINTS: Record<string, Point> = {
  'the reading looks for a former file': reading((r) => heldVault(r, 'former')),
  'the Echo reads a piece': reading((r) => heldEcho(r, 'nand')),
  'the file is sealed': reading((r) => heldVault(r, 'close')),
  'the person gives the access data': {
    begin: async (r) => {
      const held = heldAnswer(() => unit)
      return { work: taking(r, held.ask), reached: held.reached, release: held.release }
    },
  },
  'the file is sealed again': {
    begin: async (r) => {
      await taking(r)
      const held = heldVault(r, 'close')
      return { work: r.session.reseal(unitFiles(2)), ...held }
    },
    codes: { 'the connection was lost': 'E_SESSION' },
  },
  'the working copy is checked': staged('check', 'check'),
  'the Echo is recognised': staged('recognise', 'file'),
  'the working copy is handed out': staged('saved', 'file'),
  'the saved file is read': staged('accept', 'digest'),
  'the preparation is collected': {
    begin: async (r) => {
      const { accepted } = await prepared(r)
      const held = heldAnswer(() => evidence(r))
      return { work: r.session.permit(accepted, held.ask), reached: held.reached, release: held.release }
    },
  },
  'the journal notes an attach': sending('attach', heldRecord),
  'the Echo attaches': sending('attach', (r) => heldEcho(r, 'flash')),
  'the journal notes a write': sending('write', heldRecord),
  'the Echo writes': {
    ...sending('write', (r) => heldEcho(r, 'flash')),
    events: ['the connection was lost', 'a start from the flash was possible', 'the lock was lost', 'a newer capture used the vault'],
  },
  'the journal notes that everything was written': {
    begin: async (r) => {
      const { permit } = await permitting(r)
      await r.session.echo.write(permit, 'system_b', 'image', SUM)
      const held = heldRecord(r)
      return { work: r.session.finished(), ...held }
    },
    events: ['the lock was lost', 'the session was closed'],
  },
  'the Echo answers hello': {
    begin: async (r) => {
      const held = heldEcho(r, 'hello')
      return { work: r.session.connect(r.soft.od), ...held }
    },
    events: ['the connection was lost', 'the lock was lost'],
  },
}

const DURING = ['the connection was lost', 'a start from the flash was possible', 'the lock was lost', 'a newer reading began', 'a newer capture used the vault']

describe.each(Object.entries(POINTS))('a request that does not return, while %s', (point, { begin, events = DURING, codes = {} }) => {
  const reads = ['the reading looks for a former file', 'the Echo reads a piece', 'the person gives the access data']
  const fitting = events.filter((event) => event !== 'a newer capture used the vault' || (!reads.includes(point) && !point.startsWith('the file is sealed')))

  test.each(fitting)('%s', async (event) => {
    const r = await rig()
    const { work, reached, release } = await begin(r)
    const outcome = work.then(() => 'passed', (error: Stop) => error.code)
    await reached
    const before = flashed(r.soft)
    const happening = EVENTS[event] as Happening
    await happening.happen(r)
    if (event === 'a newer capture used the vault') release()
    expect(await soon(outcome)).toBe(codes[event] ?? happening.code)
    release()
    await tick()
    expect(flashed(r.soft)).toEqual(before)
  })
})

describe('the connection', () => {
  test('needs to be there to read, to attach, to permit and to write', async () => {
    const r = await rig()
    r.session.disconnected()
    await refused(taking(r), 'E_LINK')
    await r.session.connect(r.soft.od)
    const { accepted } = await prepared(r)
    const permit = await r.session.permit(accepted, async () => evidence(r))
    r.session.disconnected()
    await silent(r, () => r.session.echo.attach(accepted), 'E_LINK')
    await silent(r, () => r.session.permit(accepted, async () => evidence(r)), 'E_LINK')
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image', SUM), 'E_LINK')
  })

  test('a reading that was refused for want of a connection voids nothing', async () => {
    const r = await rig()
    const recognised = await recognising(r)
    r.session.disconnected()
    await refused(taking(r), 'E_LINK')
    expect((await r.session.saved(recognised)).size).toBeGreaterThan(0)
  })

  test('lost while a command is sent, it is gone for this session although the Echo would still answer', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    vi.spyOn(r.soft.od, 'flash').mockRejectedValueOnce(new LinkLost())
    await refused(r.session.echo.write(permit, 'system_b', 'image', SUM), 'E_LINK')
    await silent(r, () => r.session.echo.attach(accepted), 'E_LINK')
    await r.session.connect(r.soft.od)
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image', SUM), 'E_LINK')
    await r.session.echo.attach(accepted)
  })

  test('lost while the Echo is read, it is gone for this session although the Echo would still answer', async () => {
    const r = await rig()
    vi.spyOn(r.soft.od, 'nand').mockRejectedValueOnce(new LinkLost())
    await refused(taking(r), 'E_LINK')
    await silent(r, () => taking(r), 'E_LINK')
    await r.session.connect(r.soft.od)
    await r.session.check(await taking(r))
  })

  test('lost while the Echo is read, a new one takes over and the old reading does not end it', async () => {
    const r = await rig()
    const held = heldEcho(r, 'nand')
    const work = taking(r)
    const outcome = work.catch((error: Stop) => error.code)
    await held.reached
    r.soft.unplug()
    expect(await outcome).toBe('E_LINK')
    held.release()
    const { soft } = knownSoft(r.echo)
    await silent(r, () => taking(r), 'E_LINK')
    await r.session.connect(soft.od)
    await r.session.check(await taking(r))
  })

  test('an old reading that ends with a lost link leaves the new link alone', async () => {
    const r = await rig()
    const held = heldEcho(r, 'nand')
    const outcome = taking(r).catch((error: Stop) => error.code)
    await held.reached
    r.session.disconnected()
    await r.session.connect(r.soft.od)
    expect(await outcome).toBe('E_LINK')
    held.release()
    await r.session.check(await taking(r))
  })

  test('an old command that ends with a lost link leaves the new link alone', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    let fail = (_: Error): void => {}
    const od = { ...r.soft.od, hello: () => r.soft.od.hello(), flash: () => new Promise<never>((_, reject) => (fail = reject)) }
    await r.session.connect(od as never)
    const outcome = r.session.echo.attach(accepted).catch((error: Stop) => error.code)
    await tick()
    r.session.disconnected()
    await r.session.connect(r.soft.od)
    expect(await outcome).toBe('E_LINK')
    fail(new LinkLost())
    await tick()
    await r.session.echo.attach(accepted)
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image', SUM), 'E_LINK')
  })

  test('of two connects at once only the later one counts', async () => {
    const r = await rig()
    const first = heldEcho(r, 'hello')
    const early = r.session.connect(r.soft.od).catch((error: Stop) => error.code)
    await first.reached
    const late = r.session.connect(r.soft.od)
    first.release()
    expect(await early).toBe('E_LINK')
    await late
    await taking(r)
  })

  test('a file that is sealed again ends a command that does not return', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldEcho(r, 'flash')
    const outcome = r.session.echo.attach(accepted).then(() => 'passed', (error: Stop) => error.code)
    await held.reached
    await r.session.reseal(unitFiles(2))
    expect(await soon(outcome)).toBe('E_SESSION')
    held.release()
  })

  test('of two sealings at once only the later one counts', async () => {
    const r = await rig()
    await taking(r)
    const older = r.session.reseal(unitFiles(2)).then(() => 'passed', (error: Stop) => error.code)
    const newer = r.session.reseal(unitFiles(3))
    expect(await older).toBe('E_SESSION')
    await r.session.check(await newer)
  })

  test('a newer reading ends the older one', async () => {
    const r = await rig()
    const older = taking(r).catch((error: Stop) => error.code)
    const newer = taking(r)
    expect(await older).toBe('E_SESSION')
    await r.session.check(await newer)
  })
})

describe('the reading', () => {
  const file = (r: Rig): string => sha(r.shelf.bytes('backup.tar'))

  test('asks for the access files once, and after a reload takes those of the file that the Echo still matches', async () => {
    const shelf = fakeShelf()
    let asked = 0
    const draw = async () => {
      asked++
      return unit
    }
    const first = await rig({ shelf })
    await taking(first, draw)
    const wanted = file(first)
    first.session.close()
    const next = await rig({ shelf })
    const taken = await next.session.read({
      signed: signature.signed, open: releaseFiles(signature), draw: async () => {
        asked++
        return unitFiles(2)
      },
    })
    expect(asked).toBe(1)
    expect(file(next)).toBe(wanted)
    await next.session.check(taken)
  })

  test('does not take the access files of the file of another Echo', async () => {
    const shelf = fakeShelf()
    const first = await rig({ shelf })
    await taking(first)
    first.session.close()
    let asked = 0
    const next = await rig({ shelf, echo: knownEcho({ address: '020000000002' }) })
    await taking(next, async () => {
      asked++
      return unitFiles(2)
    })
    expect(asked).toBe(1)
  })

  test('the file that is sealed again is the only one that counts, and only for this session', async () => {
    const r = await rig()
    const old = await showing(r)
    const taken = await r.session.reseal(unitFiles(2))
    const recognised = await r.session.recognise(await r.session.check(taken))
    await refused(r.session.accept(recognised, old.file), 'E_FILE')
    await r.session.accept(recognised, await r.session.saved(recognised))
  })

  test('that fails leaves the file of the storage free', async () => {
    const r = await rig()
    r.soft.before = (command) => {
      if (command.name === 'nand') r.soft.unplug()
    }
    await refused(taking(r), 'E_LINK')
    await vi.waitFor(() => expect(r.shelf.locked.size).toBe(0))
  })

  test('nothing can be sealed again before a reading or after it was voided', async () => {
    const r = await rig()
    await refused(r.session.reseal(unit), 'E_SESSION', /not valid any more/)
    await taking(r)
    r.session.flashStarted()
    await refused(r.session.reseal(unit), 'E_SESSION', /not valid any more/)
    r.session.close()
    await refused(r.session.reseal(unit), 'E_TAB')
  })
})

describe('the working copy', () => {
  test('that was damaged is refused, and the reading does not count any more', async () => {
    const r = await rig()
    const taken = await taking(r)
    const stored = r.shelf.bytes('backup.tar')
    stored[5000] = (stored[5000] as number) ^ 1
    await refused(r.session.check(taken), 'E_BACKUP')
    await refused(r.session.check(taken), 'E_SESSION')
  })

  test('that cannot be read while the Echo is recognised voids the reading', async () => {
    const r = await rig()
    const copied = await copying(r)
    r.store.on.file = async (call) => {
      delete r.store.on.file
      const real = (await call()) as Blob
      return { size: real.size, slice: () => ({ arrayBuffer: () => Promise.reject(new DOMException('gone', 'NotFoundError')) }) }
    }
    await refused(r.session.recognise(copied), 'E_DISK', /was lost/)
    await refused(r.session.recognise(copied), 'E_SESSION')
  })

  test('of an Echo that is not known stops with the list of the checks', async () => {
    const rules = structuredClone(whole.rules)
    rules.known.firmware.tee = SUM
    const r = await rig({ echo: { ...whole, rules } })
    const copied = await copying(r)
    const stop = await r.session.recognise(copied).catch((error: Unsupported) => error)
    expect(stop).toBeInstanceOf(Unsupported)
    expect(stop).toMatchObject({ code: 'E_DEVICE', checks: ['tee-version'] })
    expect(flashed(r.soft)).toEqual([])
  })

  test('from which no way back can be made is refused', async () => {
    const r = await rig({ echo: knownEcho({ second: true }) })
    const copied = await copying(r)
    await refused(r.session.recognise(copied), 'E_BASELINE', /two versions/)
    expect(flashed(r.soft)).toEqual([])
  })
})

describe('the saved file', () => {
  const rejected = async (file: (data: Bytes) => Blob | Promise<Blob>, read = true): Promise<void> => {
    const r = await rig()
    const shown = await showing(r)
    let digests = 0
    r.store.on.digest = (call) => {
      digests++
      return call()
    }
    const wrong = await file(await bytes(shown.file))
    await refused(r.session.accept(shown.recognised, wrong), 'E_FILE', /not the saved backup/)
    expect(digests).toBe(read ? 1 : 0)
    const accepted = await r.session.accept(shown.recognised, shown.file)
    await r.session.echo.attach(accepted)
  }

  test('that is shorter is refused without being read', () => rejected((data) => new Blob([data.subarray(0, data.length - 1)]), false))

  test('that is longer is refused without being read', () => rejected((data) => new Blob([concat(data, new Uint8Array(1))]), false))

  test('that is empty is refused without being read', () => rejected(() => new Blob([]), false))

  test.each([['the start', () => 0], ['the middle', (length: number) => length >> 1], ['the end', (length: number) => length - 1]])(
    'with one bit other at %s is refused',
    (_, at) => rejected((data) => flipped(data, at(data.length))),
  )

  const stored = async (echo: KnownEcho): Promise<Blob> => {
    const r = await rig({ echo })
    return (await showing(r)).file
  }

  test('of another Echo is refused', async () => {
    const other = await stored(knownEcho({ address: '020000000002' }))
    await rejected(() => other)
  })

  test('that is an older backup of the same Echo is refused', async () => {
    const older = await stored(knownEcho({ system: 0x70 }))
    await rejected(() => older)
  })

  test('is judged by its bytes, not by its name or date', async () => {
    const r = await rig()
    const shown = await showing(r)
    await r.session.accept(shown.recognised, new File([shown.file], 'holiday.jpg', { lastModified: 0 }))
  })

  test('that changes while it is read is refused', async () => {
    const r = await rig()
    const shown = await showing(r)
    let size = shown.file.size
    const moving = shown.file.slice()
    Object.defineProperty(moving, 'size', { get: () => size })
    r.store.on.digest = async () => {
      size++
      return { size: shown.file.size, sha256: sha(await bytes(shown.file)) }
    }
    await refused(r.session.accept(shown.recognised, moving), 'E_FILE', /not the saved backup/)
  })

  test('that vanished is refused and can be chosen again', async () => {
    const r = await rig()
    const shown = await showing(r)
    r.store.on.digest = () => {
      delete r.store.on.digest
      return Promise.reject(new Stop('E_FILE', 'The file could not be read.'))
    }
    await refused(r.session.accept(shown.recognised, shown.file), 'E_FILE', /could not be read/)
    await r.session.accept(shown.recognised, shown.file)
  })
})

describe('the permission to write', () => {
  const wrong: [string, RegExp, (found: Evidence) => void][] = [
    ['another Echo was attached', /not opened for this Echo/, (found) => (found.attach.unit = SUM)],
    ['the attach is named for a start in which none was made', /did not open the flash/, (found) => (found.attach.boot = THIRD_BOOT)],
    ['one volume differs', /volumes on the Echo/, (found) => (found.volumes.system_b = SUM)],
    ['one volume is missing', /volumes on the Echo/, (found) => delete found.volumes.cache],
    ['a volume is added', /volumes on the Echo/, (found) => (found.volumes.userdata = SUM)],
    ['the way back ended with an error', /did not accept the way back/, (found) => (found.acceptance.code = 1)],
    ['the way back ended with no code', /did not accept the way back/, (found) => (found.acceptance.code = null)],
    ['no order was given', /another order/, (found) => (found.acceptance.lines = [])],
    ['the loaders are in the other order', /another order/, (found) => (found.acceptance.lines = [SWAPPED])],
    ['the order is given twice', /another order/, (found) => (found.acceptance.lines = [ORDER, ORDER])],
    ['a second order follows', /another order/, (found) => (found.acceptance.lines = [ORDER, SWAPPED])],
    ['the order has more at its end', /another order/, (found) => (found.acceptance.lines = [`${ORDER}, more`])],
    ['no loader is known to be sound', /no sound U-Boot/, (found) => (found.acceptance.lines = [UNSOUND, ORDER])],
    ['the second start is another than the connected one', /not in the second start/, (found) => (found.restart.boot = THIRD_BOOT)],
  ]

  test.each(wrong)('is refused when %s', async (_, message, change) => {
    const r = await rig()
    const { accepted } = await prepared(r)
    await silent(r, () => r.session.permit(accepted, async () => evidence(r, change)), 'E_STATE', message)
    await r.session.permit(accepted, async () => evidence(r))
  })

  test('is refused when the Echo was not started again', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    await r.session.echo.attach(accepted)
    await silent(r, () => r.session.permit(accepted, async () => evidence(r, (found) => (found.restart.boot = BOOT))), 'E_STATE', /not started again/)
  })

  test('is refused when no attach was made at all', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    await restarted(r)
    await silent(r, () => r.session.permit(accepted, async () => evidence(r)), 'E_STATE', /did not open the flash/)
  })

  test('is refused when the attach failed', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    r.state.code = 1
    expect((await r.session.echo.attach(accepted)).code).toBe(1)
    await restarted(r)
    await silent(r, () => r.session.permit(accepted, async () => evidence(r)), 'E_STATE', /did not open the flash/)
  })

  test('is refused when another acceptance of the same session made the attach', async () => {
    const r = await rig()
    const first = await accepting(r)
    await r.session.echo.attach(first.accepted)
    const second: Accepted = await r.session.accept(first.recognised, first.file)
    await restarted(r)
    await silent(r, () => r.session.permit(second, async () => evidence(r)), 'E_STATE', /did not open the flash/)
    await r.session.permit(first.accepted, async () => evidence(r))
  })

  test.each([true, undefined])('a start from the flash that was possible (%s) voids everything', async (fromFlash) => {
    const r = await rig()
    const { accepted } = await prepared(r)
    const possible = evidence(r, (found) => (found.restart.fromFlash = fromFlash as boolean))
    await silent(r, () => r.session.permit(accepted, async () => possible), 'E_STATE', /read again/)
    await silent(r, () => r.session.permit(accepted, async () => evidence(r)), 'E_SESSION')
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
  })

  test('the Echo that could not be asked gives no permission', async () => {
    const r = await rig()
    const { accepted } = await prepared(r)
    await silent(r, () => r.session.permit(accepted, async () => {
      throw new Stop('E_FLASH', 'no')
    }), 'E_FLASH')
    await r.session.permit(accepted, async () => evidence(r))
  })
})

describe('the journal', () => {
  test.each(['writing', 'written', '', 'garbage'])('that says %j leaves only the way back', async (journal) => {
    const r = await rig({ journal })
    await silent(r, () => taking(r), 'E_STATE', /only the way back/)
    expect(r.shelf.log).toEqual([])
    expect(r.record.text).toBe(journal)
  })

  test.each(['nothing', 'attached'])('that says %j gives no step and no permission', async (journal) => {
    const r = await rig({ journal })
    await silent(r, () => r.session.echo.attach({} as never), 'E_SESSION')
    await refused(r.session.saved({} as never), 'E_SESSION')
    await taking(r)
  })

  test('that cannot be read counts as writing', async () => {
    const record: SessionRecord = { read: () => Promise.reject(new Error('unreadable')), write: async () => {} }
    const session = await openSession({ navigator: { locks: lockWorld() } }, { rules: whole.rules, record, vault: vaultsOf(fakeShelf(), whole).open })
    expect(session.phase()).toBe('writing')
  })

  test('once writing began, no new reading and no new file are made, also after a start from the flash', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    await r.session.echo.write(permit, 'system_b', 'image', SUM)
    const stored = sha(r.shelf.bytes('backup.tar'))
    await refused(taking(r), 'E_STATE', /only the way back/)
    await refused(r.session.reseal(unitFiles(2)), 'E_STATE', /only the way back/)
    r.session.flashStarted()
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image', SUM), 'E_SESSION')
    await refused(taking(r), 'E_STATE', /only the way back/)
    expect(r.record.text).toBe('writing')
    expect(sha(r.shelf.bytes('backup.tar'))).toBe(stored)
  })

  test('a start from the flash with only an attach leaves a new reading', async () => {
    const r = await rig()
    const { accepted } = await prepared(r)
    r.session.flashStarted()
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
    expect(r.record.text).toBe('attached')
    await r.session.check(await taking(r))
  })

  test('an attach does not take writing back to attached', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    await r.session.echo.write(permit, 'system_b', 'image', SUM)
    r.session.disconnected()
    await r.session.connect(r.soft.od)
    await r.session.echo.attach(accepted)
    expect(r.record.writes).toEqual(['attached', 'writing'])
    expect(r.session.phase()).toBe('writing')
  })

  test.each(['attach', 'write'])('that cannot be written stops the %s before it is sent', async (stage) => {
    const r = await rig()
    const use = await (STAGES[stage] as (r: Rig) => Promise<Using>)(r)
    r.record.broken = true
    await silent(r, use, 'E_DISK', /could not keep a note/)
    r.record.broken = false
    await use()
  })

  test('can be finished only while writing, and then nothing more is sent', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    await refused(r.session.finished(), 'E_STATE', /Nothing was being written/)
    await r.session.echo.write(permit, 'system_b', 'image', SUM)
    await r.session.finished()
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image', SUM), 'E_STATE', /Everything was written/)
    await silent(r, () => r.session.echo.attach(accepted), 'E_STATE', /Everything was written/)
    await refused(r.session.finished(), 'E_STATE', /Nothing was being written/)
    expect(r.record.writes).toEqual(['attached', 'writing', 'written'])
  })

  test('cannot be finished after the lock was lost', async () => {
    const r = await rig()
    const { permit } = await permitting(r)
    await r.session.echo.write(permit, 'system_b', 'image', SUM)
    await r.locks.steal()
    await refused(r.session.finished(), 'E_TAB')
    expect(r.record.text).toBe('writing')
  })
})

describe('the one lock', () => {
  test.each(['attach', 'write'])('that is lost while the Echo is asked whether it is free stops the %s before it is sent', async (stage) => {
    const r = await rig()
    const use = await (STAGES[stage] as (r: Rig) => Promise<Using>)(r)
    let asked = 0
    r.soft.before = async ({ name }) => {
      if (name !== 'hello') return
      asked += 1
      await r.locks.steal()
    }
    await silent(r, use, 'E_TAB')
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(asked).toBe(1)
    expect(flashed(r.soft).filter((words) => !words.startsWith('attach'))).toEqual([])
    expect(flashed(r.soft)).toHaveLength(stage === 'attach' ? 0 : 1)
  })

  const open = (env: LockEnvironment) => openSession(env, { rules: whole.rules, record: memory(), vault: vaultsOf(fakeShelf(), whole).open })

  test('lets one session be, until it is closed', async () => {
    const env: LockEnvironment = { navigator: { locks: lockWorld() } }
    const first = await open(env)
    await refused(open(env), 'E_TAB', /another tab/)
    first.close()
    await tick()
    const second: Session = await open(env)
    second.close()
  })

  test('is needed: without it there is no session', async () => {
    await refused(open({ navigator: {} }), 'E_TAB', /cannot keep a second tab away/)
  })

  test('that is refused by the browser gives no session', async () => {
    const env: LockEnvironment = { navigator: { locks: { request: async () => Promise.reject(new Error('no')) } } }
    await expect(open(env)).rejects.toThrow('no')
  })

  test('that was lost ends the session for good', async () => {
    const r = await rig()
    await r.locks.steal()
    await refused(taking(r), 'E_TAB')
    await refused(r.session.connect(r.soft.od), 'E_TAB')
    await refused(taking(r), 'E_TAB')
    expect(r.store.made).toEqual([])
  })
})

describe('the record of the session in the private storage', () => {
  const folder = (failure?: string) => {
    let stored: string | null = null
    const handle = {
      getFile: async () => ({ text: async () => stored as string }),
      createWritable: async () => {
        let next = ''
        return {
          write: async (text: string) => void (next = text),
          close: async () => void (stored = next),
        }
      },
    }
    return async () =>
      ({
        getFileHandle: async (name: string, options?: { create: boolean }) => {
          expect(name).toBe('session')
          if (failure) throw new DOMException('no', failure)
          if (stored === null && !options?.create) throw new DOMException('gone', 'NotFoundError')
          return handle
        },
      }) as unknown as FileSystemDirectoryHandle
  }

  test('is nothing while there is no file, and then what was written last', async () => {
    const record = privateRecord(folder())
    expect(await record.read()).toBeNull()
    await record.write('attached')
    await record.write('writing')
    expect(await record.read()).toBe('writing')
  })

  test('that cannot be read is an error, not nothing', async () => {
    await expect(privateRecord(folder('NotReadableError')).read()).rejects.toMatchObject({ name: 'NotReadableError' })
  })
})

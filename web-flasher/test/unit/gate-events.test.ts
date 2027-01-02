import { describe, expect, test, vi } from 'vitest'
import { capture } from '../../src/core/capture'
import { LinkLost } from '../../src/core/stop'
import { unitFiles } from '../../testkit/archive'
import {
  accepting, asks, chosen, copying, emptyShelf, flashed, heldAnswer, heldEcho, heldRecord, heldVault, job,
  opening, outcomeOf, permitting, ready, recognising, reopening, rig, showing, signature, silent, soon, PAIR, taking, takingAgain, tick, writingAll,
  unit, type Held, type Rig,
} from '../../testkit/gate-rig'
import { knownSoft } from '../../testkit/known-echo'
import { BOOT, releaseFiles } from '../../testkit/vault'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))
vi.mock('../../shared/plan.json', async (original) => (await import('../../testkit/small-plan')).small(await original()))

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
  save: async (r) => {
    const recognised = await recognising(r)
    return () => r.session.save(recognised)
  },
  accept: async (r) => {
    const { recognised, file } = await showing(r)
    const picked = await chosen(file)
    return () => r.session.accept(recognised, picked)
  },
  attach: async (r) => {
    const { accepted } = await accepting(r)
    return () => r.session.echo.attach(accepted)
  },
  acceptWayBack: async (r) => {
    const { accepted } = await opening(r)
    return () => r.session.acceptWayBack(accepted, r.upload)
  },
  status: async (r) => {
    await opening(r)
    return () => r.session.echo.status()
  },
  verify: async (r) => {
    await opening(r)
    return () => r.session.echo.verify('boot_a', 258048, r.echo.volumes.boot_a as string)
  },
  permit: async (r) => {
    const { accepted } = await reopening(r)
    return () => r.session.permit(accepted)
  },
  provision: async (r) => {
    const { permit } = await permitting(r)
    await r.session.echo.access(permit)
    return () => r.session.echo.provision(permit, 'saved.tar')
  },
  access: async (r) => {
    const { permit } = await permitting(r)
    return () => r.session.echo.access(permit)
  },
  write: async (r) => {
    const { permit } = await ready(r)
    return () => r.session.echo.write(permit, 'system_b', 'image')
  },
  writePair: async (r) => {
    const { permit } = await ready(r)
    return () => r.session.echo.writePair(permit, ...PAIR)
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
  never?: string[]
  codes?: Record<string, string>
}

const LOCAL = ['check', 'recognise', 'save', 'accept']
const WRITES = ['access', 'provision', 'write', 'writePair']
const BEGUN = ['provision', 'write', 'writePair']

const EVENTS: Record<string, Happening> = {
  'the connection was lost': { happen: (r) => r.session.disconnected(), code: 'E_LINK', keeps: LOCAL },
  'the connection was lost and came back': {
    happen: async (r) => {
      r.session.disconnected()
      await r.session.connect(r.soft.od)
    },
    code: 'E_STATE',
    keeps: [...LOCAL, 'attach'],
    codes: Object.fromEntries(WRITES.map((stage) => [stage, 'E_LINK'])),
  },
  'a start from the flash was possible': { happen: (r) => r.session.flashStarted(), code: 'E_SESSION' },
  'the lock was lost': { happen: (r) => r.locks.steal(), code: 'E_TAB' },
  'the session was closed': { happen: (r) => void r.session.close(), code: 'E_TAB' },
  'the vault failed': {
    happen: async (r) => {
      r.shelf.fail = (operation) => (operation.kind === 'file' ? 'NotReadableError' : null)
      await expect(r.store.last().size()).rejects.toMatchObject({ code: 'E_DISK' })
      r.shelf.fail = () => null
    },
    code: 'E_SESSION',
  },
  'the file was sealed again': { happen: (r) => r.session.reseal(unitFiles(2)), code: 'E_SESSION', never: BEGUN },
  'a newer reading began': { happen: (r) => takingAgain(r), code: 'E_SESSION', never: BEGUN },
  'a newer capture used the vault': { happen: external, code: 'E_SESSION' },
}

describe.each(Object.entries(EVENTS))('after %s', (_, { happen, code, keeps = [], never = [], codes = {} }) => {
  test.each(Object.keys(STAGES).filter((stage) => !never.includes(stage)))('the step %s', async (stage) => {
    const r = await rig()
    const use = await (STAGES[stage] as (r: Rig) => Promise<Using>)(r)
    await happen(r)
    if (keeps.includes(stage)) await use()
    else await silent(r, use, codes[stage] ?? code)
  })
})

type Begun = Held & { work: Promise<unknown> }

interface Point {
  begin: (r: Rig) => Promise<Begun>
  events?: string[]
  codes?: Record<string, string>
  empty?: boolean
  talks?: boolean
}

const DURING = ['the connection was lost', 'a start from the flash was possible', 'the lock was lost', 'a newer reading began', 'a newer capture used the vault']
const READING = DURING.filter((event) => event !== 'a newer capture used the vault')

const during = (stage: string, hold: (r: Rig) => Held, extra: Partial<Point> = {}): Point => ({
  begin: async (r) => {
    const use = await (STAGES[stage] as (r: Rig) => Promise<Using>)(r)
    const held = hold(r)
    return { work: use(), ...held }
  },
  talks: !LOCAL.includes(stage),
  ...extra,
})

const reading = (hold: (r: Rig) => Held, extra: Partial<Point> = {}): Point => ({
  begin: async (r) => {
    const held = hold(r)
    return { work: taking(r), ...held }
  },
  events: READING,
  ...extra,
})

const vault = (method: Parameters<typeof heldVault>[1]) => (r: Rig) => heldVault(r, method)
const echo = (wanted: Parameters<typeof heldEcho>[1]) => (r: Rig) => heldEcho(r, wanted)

const uploading = (r: Rig): Held & { upload: (list: Parameters<Rig['upload']>[0]) => Promise<string> } => {
  const held = heldAnswer(() => '/run/od1/files/factory/sums')
  return {
    reached: held.reached,
    release: held.release,
    upload: async (list) => {
      await r.upload(list)
      return held.ask()
    },
  }
}

const POINTS: Record<string, Point> = {
  'the reading looks for a former file': reading(vault('former'), { talks: true }),
  'the Echo reads a piece': reading(echo(asks('nand')), { talks: true }),
  'the file is sealed': reading(vault('close')),
  'the person gives the access data': {
    begin: async (r) => {
      const held = heldAnswer(() => unit)
      return { work: taking(r, held.ask), reached: held.reached, release: held.release }
    },
    events: READING,
    empty: true,
  },
  'the file is sealed again': {
    begin: async (r) => {
      await taking(r)
      const held = heldVault(r, 'close')
      return { work: r.session.reseal(unitFiles(2)), ...held }
    },
    codes: { 'the connection was lost': 'E_SESSION' },
  },
  'the working copy is checked': during('check', vault('check')),
  'the Echo is recognised': during('recognise', vault('file')),
  'the working copy is handed out': during('save', vault('file')),
  'the person saves the file': during('save', (r) => {
    const held = heldAnswer(() => null)
    r.saving.wait = held.ask().then(() => {})
    return { reached: Promise.resolve(), release: held.release }
  }),
  'the saved file is read': during('accept', vault('digest')),
  'the size of the working copy is asked before an attach': during('attach', vault('size')),
  'the Echo answers before an attach': during('attach', echo(asks('hello'))),
  'the Echo reads the identity block': during('attach', echo(asks('nand'))),
  'the identity block is fetched': during('attach', echo(asks('get'))),
  'the identity block is removed': during('attach', echo(asks('rm'))),
  'the journal notes an attach': during('attach', heldRecord),
  'the Echo attaches': during('attach', echo(job('attach'))),
  'the Echo gives its status for the way back': during('acceptWayBack', echo(job('status'))),
  'the Echo verifies for the way back': during('acceptWayBack', echo(job('verify'))),
  'the files for the way back are uploaded': {
    begin: async (r) => {
      const { accepted } = await opening(r)
      const held = uploading(r)
      return { work: r.session.acceptWayBack(accepted, held.upload), reached: held.reached, release: held.release }
    },
    talks: true,
  },
  'the Echo accepts the way back': during('acceptWayBack', echo(job('rollback'))),
  'the flash is closed after the acceptance': during('acceptWayBack', echo(job('detach'))),
  'the Echo answers a status': during('status', echo(job('status'))),
  'the Echo verifies a volume': during('verify', echo(job('verify'))),
  'the Echo verifies before the permission': during('permit', echo(job('verify'))),
  'the working copy is read back before the permission': during('permit', vault('check')),
  'the size of the working copy is asked before the first write': during('access', vault('size')),
  'the files for the settings are uploaded': during('access', echo(asks('put'))),
  'the journal notes a write': during('access', heldRecord),
  'the Echo writes the settings': during('access', echo(job('access'))),
  'the Echo writes': during('write', echo(job('write'))),
  'the journal notes that everything was written': {
    begin: async (r) => {
      const { permit, accepted } = await permitting(r)
      await writingAll(r, permit)
      const held = heldRecord(r)
      return { work: r.session.finished(accepted), ...held }
    },
    events: ['the lock was lost', 'the session was closed'],
  },
  'the Echo answers hello to a new connection': {
    begin: async (r) => {
      const held = heldEcho(r, asks('hello'))
      return { work: r.session.connect(r.soft.od), ...held }
    },
    events: ['the connection was lost', 'the lock was lost'],
  },
}

describe.each(Object.entries(POINTS))('a request that does not return, while %s', (_, { begin, events = DURING, codes = {}, empty = false, talks = false }) => {
  test.each(events.filter((event) => !talks || event !== 'a newer reading began'))('%s', async (event) => {
    const r = await rig(empty ? { shelf: emptyShelf() } : {})
    const { work, reached, release } = await begin(r)
    const outcome = outcomeOf(work)
    await reached
    await tick()
    const before = flashed(r.soft)
    const happening = EVENTS[event] as Happening
    const newer = event === 'a newer reading began' ? outcomeOf(takingAgain(r)) : null
    if (!newer) await happening.happen(r)
    if (event === 'a newer capture used the vault') release()
    expect(await soon(outcome)).toBe(codes[event] ?? happening.code)
    if (newer) {
      r.session.flashStarted()
      await soon(newer)
    }
    release()
    await tick()
    expect(flashed(r.soft)).toEqual(before)
  })
})

test.each(Object.entries(POINTS).filter(([, { talks }]) => talks))('a newer reading is refused and ends nothing, while %s', async (_, { begin }) => {
  const r = await rig()
  const { work, reached, release } = await begin(r)
  const outcome = outcomeOf(work)
  await reached
  await tick()
  const asked = r.soft.asked.length
  const vaults = r.store.made.length
  expect(await soon(outcomeOf(taking(r)))).toBe(r.session.phase() === 'writing' ? 'E_STATE' : 'E_BUSY')
  expect(r.soft.asked.length).toBe(asked)
  expect(r.store.made.length).toBe(vaults)
  release()
  expect(await soon(outcome)).toBe('passed')
})

describe('the connection', () => {
  test('needs to be there to read, to attach, to prove, to permit and to write', async () => {
    const r = await rig()
    r.session.disconnected()
    await silent(r, () => taking(r), 'E_LINK')
    await r.session.connect(r.soft.od)
    const { permit, accepted } = await permitting(r)
    r.session.disconnected()
    for (const work of [
      () => r.session.echo.attach(accepted), () => r.session.acceptWayBack(accepted, r.upload), () => r.session.permit(accepted),
      () => r.session.echo.write(permit, 'system_b', 'image'), () => r.session.echo.status(),
    ]) {
      const asked = r.soft.asked.length
      await silent(r, work, 'E_LINK')
      expect(r.soft.asked.length).toBe(asked)
    }
  })

  test('a reading that was refused for want of a connection voids nothing', async () => {
    const r = await rig()
    const recognised = await recognising(r)
    r.session.disconnected()
    await silent(r, () => taking(r), 'E_LINK')
    await r.session.save(recognised)
    expect(r.saved).toHaveLength(1)
  })

  test('lost while the Echo is read, it is gone for this session although the Echo would still answer', async () => {
    const r = await rig()
    vi.spyOn(r.soft.od, 'nand').mockRejectedValueOnce(new LinkLost())
    await silent(r, () => taking(r), 'E_LINK')
    await silent(r, () => taking(r), 'E_LINK')
    await r.session.connect(r.soft.od)
    await r.session.check(await taking(r))
  })

  test('lost while the Echo is read, a new one takes over and the old reading does not end it', async () => {
    const r = await rig()
    const held = heldEcho(r, asks('nand'))
    const outcome = outcomeOf(takingAgain(r))
    await held.reached
    r.soft.unplug()
    expect(await outcome).toBe('E_LINK')
    held.release()
    const fresh = knownSoft(r.echo)
    await silent(r, () => taking(r), 'E_LINK')
    await r.session.connect(fresh.soft.od)
    await r.session.check(await taking(r))
  })

  test('an old reading that ends with a lost link leaves the new link alone', async () => {
    const r = await rig()
    const held = heldEcho(r, asks('nand'))
    const outcome = outcomeOf(takingAgain(r))
    await held.reached
    r.session.disconnected()
    await r.session.connect(knownSoft(r.echo).soft.od)
    expect(await soon(outcome)).toBe('E_LINK')
    r.soft.unplug()
    held.release()
    await tick()
    await r.session.check(await taking(r))
  })

  test('of two connects at once only the later one counts', async () => {
    const r = await rig()
    const first = heldEcho(r, asks('hello'))
    const early = outcomeOf(r.session.connect(r.soft.od))
    await first.reached
    const late = r.session.connect(r.soft.od)
    first.release()
    expect(await early).toBe('E_LINK')
    await late
    await taking(r)
  })

  test('a newer reading ends the older one that only waits for the person', async () => {
    const r = await rig({ shelf: emptyShelf() })
    const held = heldAnswer(() => unit)
    const older = outcomeOf(taking(r, held.ask))
    await held.reached
    const newer = taking(r)
    expect(await soon(older)).toBe('E_SESSION')
    held.release()
    await r.session.check(await newer)
  })

  test('a reading that was ended blocks the next one until the Echo has answered it', async () => {
    const r = await rig()
    const held = heldEcho(r, asks('nand'))
    const older = outcomeOf(takingAgain(r))
    await held.reached
    r.session.flashStarted()
    expect(await soon(older)).toBe('E_SESSION')
    await silent(r, () => taking(r), 'E_BUSY')
    held.release()
    await vi.waitFor(async () => expect(await outcomeOf(takingAgain(r))).toBe('passed'))
  })

  test('of two sealings at once only the later one counts', async () => {
    const r = await rig()
    await taking(r)
    const older = outcomeOf(r.session.reseal(unitFiles(2)))
    const newer = r.session.reseal(unitFiles(3))
    expect(await older).toBe('E_SESSION')
    await r.session.check(await newer)
  })

  test('a file that is sealed again ends a command that does not return', async () => {
    const r = await rig()
    const { accepted } = await accepting(r)
    const held = heldEcho(r, job('attach'))
    const outcome = outcomeOf(r.session.echo.attach(accepted))
    await held.reached
    await r.session.reseal(unitFiles(2))
    expect(await soon(outcome)).toBe('E_SESSION')
    held.release()
  })
})

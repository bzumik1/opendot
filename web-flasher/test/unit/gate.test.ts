import { describe, expect, test, vi } from 'vitest'
import { concat, crc32, sha, utf8, view, type Bytes } from '../../src/core/bytes'
import {
  bound, fileName, listOf, phaseOf, Uncertain, Unsupported, type Binding, type SessionRecord,
} from '../../src/core/gate'
import { Stop } from '../../src/core/stop'
import { chosenFile, droppedFile, fileOf } from '../../src/host/chosen'
import type { LockEnvironment } from '../../src/host/guard'
import { openSession, privateRecord, type Session } from '../../src/host/session'
import { unitFiles } from '../../testkit/archive'
import {
  accepting, chosen, copying, dropped, dropping, emptyShelf, flashed, IMAGE, lockWorld, memory, named, permitting,
  picking, ready, recognising, refused, reopening, restarted, rig, showing, silent, soon, PAIR, PAIR_SENT, RECORDS, SUM, taking, takingAgain, tick, unit,
  vaultsOf, whole, writingAll, type Rig,
} from '../../testkit/gate-rig'
import { knownEcho, type KnownEcho } from '../../testkit/known-echo'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))
vi.mock('../../shared/plan.json', async (original) => (await import('../../testkit/small-plan')).small(await original(), { cache: 3 }))

const bytes = async (file: Blob): Promise<Bytes> => new Uint8Array(await file.arrayBuffer())

const flipped = (data: Bytes, at: number): Blob => {
  const out = data.slice()
  out[at] = (out[at] as number) ^ 1
  return new Blob([out])
}

const VERIFIED = ['verify boot_a', 'verify boot_b', 'verify system_a', 'verify system_b', 'verify cache', 'verify uboot_a', 'verify uboot_b']

describe('the whole way through the gate', () => {
  test('passes every step, sends only the commands of the reviewed programs and notes each one before it', async () => {
    const r = await rig()
    const noted: [string, string | null][] = []
    const before = r.soft.before
    r.soft.before = (command) => {
      if (command.name === 'flash') noted.push([command.words[1] as string, r.record.text])
      return before(command)
    }
    const { permit, accepted } = await permitting(r)
    expect(named(r.soft)).toEqual(['attach', 'status', ...VERIFIED, 'rollback factory', 'detach', 'attach', ...VERIFIED, 'access'])
    expect((await r.session.echo.access(permit)).code).toBe(0)
    await silent(r, () => r.session.echo.writePair(permit, ...PAIR), 'E_STATE', /settings are written before/)
    await r.session.echo.provision(permit, 'saved.tar')
    await r.session.echo.attach(accepted)
    await r.session.echo.writePair(permit, ...PAIR)
    await r.session.echo.write(permit, 'system_b', 'image')
    expect(flashed(r.soft).slice(-5)).toEqual([
      'access /run/od1/files/access', 'provision /run/od1/files/stage saved.tar', `attach ${r.echo.fingerprint}`, `write-pair ${PAIR_SENT}`, `write system_b image ${IMAGE.sha256}`,
    ])
    expect(noted.filter(([name]) => ['attach', 'provision', 'write', 'write-pair'].includes(name))).toEqual([
      ['attach', 'attached'], ['attach', 'attached'], ['provision', 'writing'], ['attach', 'writing'], ['write-pair', 'writing'], ['write', 'writing'],
    ])
    expect(r.record.writes).toEqual(['attached', 'writing'])
    await r.session.echo.write(permit, 'boot_b', 'image')
    await r.session.echo.record(permit, 'image', RECORDS[0])
    await r.session.echo.write(permit, 'system_a', 'image')
    await refused(r.session.finished(accepted), 'E_STATE', /anything else: boot_a/)
    await r.session.echo.write(permit, 'boot_a', 'image')
    await r.session.finished(accepted)
    expect(r.record.text).toBe('written')
    expect(r.session.phase()).toBe('written')
  })

  test('sends no command that attaches or writes before the file was shown', async () => {
    const r = await rig()
    const { recognised, file } = await showing(r)
    expect(flashed(r.soft)).toEqual([])
    expect(r.record.writes).toEqual([])
    expect((await bytes(file)).length).toBe(r.shelf.bytes('backup.tar').length)
    await r.session.accept(recognised, await chosen(file))
    expect(flashed(r.soft)).toEqual([])
    expect(r.record.writes).toEqual([])
  })

  test('the reading number, the hash, the release and the Echo of a proof are not to be seen or built', async () => {
    const r = await rig()
    const taken = await taking(r)
    const copied = await r.session.check(taken)
    const recognised = await r.session.recognise(copied)
    await r.session.save(recognised)
    const picked = await chosen((r.saved.at(-1) as { file: Blob }).file)
    const accepted = await r.session.accept(recognised, picked)
    for (const made of [taken, copied, recognised, picked, accepted] as object[]) {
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

  test('the list of the way back is the one of the reviewed programs, byte for byte', () => {
    const volumes = Object.fromEntries(['uboot_a', 'uboot_b', 'boot_a', 'boot_b', 'system_a', 'system_b', 'cache'].map((name) => [name, sha(utf8(name))]))
    const line = `${sha(utf8('opendot-save the-unit'))}\n`
    expect(new TextDecoder().decode(listOf(volumes, 'the-unit'))).toBe([
      ...['boot_a', 'boot_b', 'system_a', 'system_b', 'cache', 'uboot_a', 'uboot_b'].map((name) => `${sha(utf8(name))}  ${name}.bin\n`),
      `${sha(utf8(line))}  unit\n`,
    ].join(''))
  })

  test('the name of the saved file carries the day and nothing of the Echo', () => {
    expect(fileName(new Date(2026, 0, 5))).toBe('opendot-zaloha-2026-01-05.tar')
    expect(fileName(new Date(2026, 11, 28))).toBe('opendot-zaloha-2026-12-28.tar')
  })
})

describe('a step cannot be skipped', () => {
  type Use = (r: Rig, given: never) => Promise<unknown>

  const uses: [string, Use][] = [
    ['check', (r, given) => r.session.check(given)],
    ['recognise', (r, given) => r.session.recognise(given)],
    ['save', (r, given) => r.session.save(given)],
    ['accept', async (r, given) => r.session.accept(given, await chosen(new Blob([])))],
    ['acceptWayBack', (r, given) => r.session.acceptWayBack(given, r.upload)],
    ['permit', (r, given) => r.session.permit(given)],
    ['attach', (r, given) => r.session.echo.attach(given)],
    ['provision', (r, given) => r.session.echo.provision(given, 'saved.tar')],
    ['write', (r, given) => r.session.echo.write(given, 'system_b', 'image')],
    ['writePair', (r, given) => r.session.echo.writePair(given, ...PAIR)],
  ]

  test('nothing, a hand-made object, a clone, a text round trip and a proof of another kind are refused everywhere', async () => {
    const r = await rig()
    const { recognised, accepted, permit } = await permitting(r)
    const taken = await takingAgain(r)
    const own: Record<string, unknown> = { check: taken, save: recognised, accept: recognised, permit: accepted, acceptWayBack: accepted, attach: accepted }
    for (const [name, use] of uses) {
      const wrong = ['attach', 'permit', 'acceptWayBack'].includes(name) ? permit : accepted
      const real = own[name] ?? permit
      for (const given of [undefined, {}, Object.freeze({}), 'proof', structuredClone(real), JSON.parse(JSON.stringify(real)), wrong]) {
        await silent(r, () => use(r, given as never), 'E_SESSION', /not passed in this session/)
      }
    }
  })

  test('a step is not passed a second time from a proof whose values are not the present ones any more', async () => {
    const r = await rig()
    const taken = await taking(r)
    const copied = await r.session.check(taken)
    await silent(r, () => r.session.check(taken), 'E_SESSION', /not valid any more/)
    await r.session.recognise(copied)
    await silent(r, () => r.session.recognise(copied), 'E_SESSION', /not valid any more/)
  })

  test('the proof of the step before is not the proof of this step', async () => {
    const r = await rig()
    const taken = await taking(r)
    await silent(r, () => r.session.recognise(taken as never), 'E_SESSION')
    const copied = await r.session.check(taken)
    await silent(r, () => r.session.save(copied as never), 'E_SESSION')
    const recognised = await r.session.recognise(copied)
    await silent(r, () => r.session.echo.attach(recognised as never), 'E_SESSION')
    await silent(r, () => r.session.permit(recognised as never), 'E_SESSION')
    await r.session.save(recognised)
    const accepted = await r.session.accept(recognised, await chosen((r.saved.at(-1) as { file: Blob }).file))
    await silent(r, () => r.session.echo.write(accepted as never, 'system_b', 'image'), 'E_SESSION')
  })

  test('a proof of another session is refused, also with the same Echo, file and release', async () => {
    const first = await rig()
    const taken = await taking(first)
    const other = await rig()
    const theirs = await permitting(other)
    const mine = await ready(first)
    await silent(first, () => first.session.check(taken as never), 'E_SESSION', /not passed|not valid/)
    await silent(first, () => first.session.echo.attach(theirs.accepted), 'E_SESSION', /not passed/)
    await silent(first, () => first.session.echo.write(theirs.permit, 'system_b', 'image'), 'E_SESSION', /not passed/)
    await first.session.echo.write(mine.permit, 'system_b', 'image')
  })
})

describe('after a reload', () => {
  test('nothing that was in memory is there, and the journal gives none of it back', async () => {
    const first = await rig()
    const { accepted, permit, recognised } = await permitting(first)
    await first.session.close()
    const next = await rig({ shelf: first.shelf, journal: first.record.text })
    expect(next.session.phase()).toBe('attached')
    await silent(next, () => next.session.save(recognised), 'E_SESSION')
    await silent(next, () => next.session.echo.attach(accepted), 'E_SESSION')
    await silent(next, () => next.session.echo.write(permit, 'system_b', 'image'), 'E_SESSION')
    await silent(next, () => next.session.echo.status(), 'E_STATE')
    await silent(next, () => next.session.reseal(unit), 'E_SESSION')
  })
})

describe('the reading', () => {
  const file = (r: Rig): string => sha(r.shelf.bytes('backup.tar'))

  test('asks for the access files once, and after a reload takes those of the file that the Echo still matches', async () => {
    let asked = 0
    const draw = async () => {
      asked++
      return unit
    }
    const first = await rig({ shelf: emptyShelf() })
    await taking(first, draw)
    const wanted = file(first)
    await first.session.close()
    const next = await rig({ shelf: first.shelf })
    const taken = await taking(next, async () => {
      asked++
      return unitFiles(2)
    })
    expect(asked).toBe(1)
    expect(file(next)).toBe(wanted)
    await next.session.check(taken)
  })

  test('does not take the access files of the file of another Echo', async () => {
    let asked = 0
    const r = await rig({ echo: knownEcho({ address: '020000000002' }) })
    await taking(r, async () => {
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
    const before = await chosen(old.file)
    await silent(r, () => r.session.accept(recognised, before), 'E_FILE')
    await r.session.save(recognised)
    await r.session.accept(recognised, await chosen((r.saved.at(-1) as { file: Blob }).file))
  })

  test('that fails leaves the file of the storage free', async () => {
    const r = await rig()
    r.soft.before = (command) => {
      if (command.name === 'nand') r.soft.unplug()
    }
    await silent(r, () => taking(r), 'E_LINK')
    await vi.waitFor(() => expect(r.shelf.locked.size).toBe(0))
  })

  test('nothing can be sealed again before a reading or after it was voided', async () => {
    const r = await rig()
    await silent(r, () => r.session.reseal(unit), 'E_SESSION', /not valid any more/)
    await taking(r)
    r.session.flashStarted()
    await silent(r, () => r.session.reseal(unit), 'E_SESSION', /not valid any more/)
    await r.session.close()
    await silent(r, () => r.session.reseal(unit), 'E_TAB')
  })
})

describe('the working copy', () => {
  test('that was damaged is refused, and the reading does not count any more', async () => {
    const r = await rig()
    const taken = await taking(r)
    const stored = r.shelf.bytes('backup.tar')
    stored[5000] = (stored[5000] as number) ^ 1
    await silent(r, () => r.session.check(taken), 'E_BACKUP')
    await silent(r, () => r.session.check(taken), 'E_SESSION')
  })

  test('that cannot be read while the Echo is recognised voids the reading', async () => {
    const r = await rig()
    const copied = await copying(r)
    r.store.on.file = async (call) => {
      delete r.store.on.file
      const real = (await call()) as Blob
      return { size: real.size, slice: () => ({ arrayBuffer: () => Promise.reject(new DOMException('gone', 'NotFoundError')) }) }
    }
    await silent(r, () => r.session.recognise(copied), 'E_DISK', /was lost/)
    await silent(r, () => r.session.recognise(copied), 'E_SESSION')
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

  test.each([[[0, 1]], [[0]], [[1]]])('of an Echo with an OpenDot slot record in the copies %j stops before the backup is offered', async (records) => {
    const r = await rig({ echo: knownEcho({ records }) })
    const copied = await copying(r)
    await expect(r.session.recognise(copied)).rejects.toMatchObject({ code: 'E_DEVICE', checks: ['opendot'] })
    expect(flashed(r.soft)).toEqual([])
  })

  const wrongChecksum = (record: Bytes): Bytes => {
    record.set([(record[60] as number) ^ 1], 60)
    return record
  }

  const noStartsAllowed = (record: Bytes): Bytes => {
    record.set([0], 14)
    view(record).setUint32(60, crc32(record.subarray(0, 60)), true)
    return record
  }

  test.each([
    ['with other content in both copies', [0, 1], () => new Uint8Array(1000).fill(0x31)],
    ['with a record of a wrong checksum', [0, 1], wrongChecksum],
    ['with a record that allows no start', [0, 1], noStartsAllowed],
    ['with a valid record in the third block', [2], undefined],
  ])('of an Echo %s is not taken for OpenDot', async (_, records, spoil) => {
    const r = await rig({ echo: knownEcho({ records, spoil }) })
    await r.session.recognise(await copying(r))
  })

  test.each([['unnamed-data', 'data'], ['unread-block', 'unread']] as const)('with a block of %s stops before the backup is offered', async (name, headless) => {
    const r = await rig({ echo: knownEcho({ headless }) })
    const copied = await copying(r)
    const stop = await r.session.recognise(copied).catch((error: Uncertain) => error)
    expect(stop).toBeInstanceOf(Uncertain)
    expect(stop).toMatchObject({ code: 'E_BACKUP', checks: [name] })
    expect(r.saved).toEqual([])
    expect(flashed(r.soft)).toEqual([])
  })

  test('with a block whose writing had only begun goes on', async () => {
    const r = await rig({ echo: knownEcho({ headless: 'empty' }) })
    await r.session.recognise(await copying(r))
  })

  test('from which no way back can be made is refused', async () => {
    const r = await rig({ echo: knownEcho({ second: true }) })
    const copied = await copying(r)
    await silent(r, () => r.session.recognise(copied), 'E_BASELINE', /two versions/)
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
    const wrong = await chosen(await file(await bytes(shown.file)))
    await silent(r, () => r.session.accept(shown.recognised, wrong), 'E_FILE', /not the saved backup/)
    expect(digests).toBe(read ? 1 : 0)
    const accepted = await r.session.accept(shown.recognised, await chosen(shown.file))
    await r.session.echo.attach(accepted)
  }

  test('is handed to the person under the name of the design, and nothing else is given out', async () => {
    const r = await rig()
    const recognised = await recognising(r)
    expect(await r.session.save(recognised)).toBeUndefined()
    expect(r.saved).toHaveLength(1)
    expect(r.saved[0]?.name).toMatch(/^opendot-zaloha-\d{4}-\d{2}-\d{2}\.tar$/)
    expect(sha(await bytes(r.saved[0]?.file as Blob))).toBe(sha(r.shelf.bytes('backup.tar')))
  })

  test('is never a blob that the page holds, the working copy least of all', async () => {
    const r = await rig()
    const { recognised, file } = await showing(r)
    const copy = await r.store.last().file()
    for (const given of [copy, file, new File([copy], 'saved.tar'), {}, Object.freeze({}), undefined]) {
      await silent(r, () => r.session.accept(recognised, given as never), 'E_FILE', /not the saved backup/)
    }
  })

  test('can be shown by dropping it on the page', async () => {
    const r = await rig()
    const { recognised, file } = await showing(r)
    await r.session.accept(recognised, await dropped(file))
  })

  test('is taken only from a file input that changed or from a drop, one file at a time', async () => {
    const one = new File([], 'saved.tar')
    expect(fileOf(chosenFile(picking(one)))).toBe(one)
    expect(fileOf(droppedFile(dropping(one)))).toBe(one)
    const wrongType = Object.assign(new Event('click'), { dataTransfer: { files: [one] } })
    const fake = { type: 'change', target: { type: 'file', files: [one] } }
    const fakeDrop = { type: 'drop', dataTransfer: { files: [one] } }
    for (const make of [
      () => chosenFile(picking()), () => chosenFile(picking(one, one)), () => chosenFile(dropping(one)), () => chosenFile(new Event('change')),
      () => chosenFile(one as never), () => chosenFile(fake as never), () => droppedFile(wrongType), () => droppedFile(picking(one)),
      () => droppedFile(dropping()), () => droppedFile(dropping(one, one)), () => droppedFile(new Event('drop')), () => droppedFile(fakeDrop as never),
    ]) expect(make).toThrow('Choose one file')
    expect(fileOf({} as never)).toBeNull()
  })

  test.each([['text', 'change'], ['file', 'input']])('is not taken from an input of type %s on its %s event', (type, fired) => {
    class Input extends EventTarget {
      readonly type = type
      readonly files = [new File([], 'saved.tar')]
    }
    let seen = new Event(fired)
    const input = new Input()
    input.addEventListener(fired, (event) => {
      seen = event
    })
    input.dispatchEvent(seen)
    expect(() => chosenFile(seen)).toThrow('Choose one file')
  })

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
    await r.session.accept(shown.recognised, chosenFile(picking(new File([shown.file], 'holiday.jpg', { lastModified: 0 }))))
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
    const picked = chosenFile(picking(moving))
    await silent(r, () => r.session.accept(shown.recognised, picked), 'E_FILE', /not the saved backup/)
  })

  test('that vanished is refused and can be chosen again', async () => {
    const r = await rig()
    const shown = await showing(r)
    r.store.on.digest = () => {
      delete r.store.on.digest
      return Promise.reject(new Stop('E_FILE', 'The file could not be read.'))
    }
    const picked = await chosen(shown.file)
    await silent(r, () => r.session.accept(shown.recognised, picked), 'E_FILE', /could not be read/)
    await r.session.accept(shown.recognised, picked)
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
    await silent(r, () => r.session.save({} as never), 'E_SESSION')
    await taking(r)
  })

  test('that cannot be read counts as writing', async () => {
    const record: SessionRecord = { read: () => Promise.reject(new Error('unreadable')), write: async () => {} }
    const session = await openSession(
      { navigator: { locks: lockWorld() } },
      { rules: whole.rules, record, vault: vaultsOf(emptyShelf(), whole).open, download: () => {} },
    )
    expect(session.phase()).toBe('writing')
  })

  test('once writing began, no new reading and no new file are made, also after a start from the flash', async () => {
    const r = await rig()
    const { permit, accepted } = await ready(r)
    await r.session.echo.write(permit, 'system_b', 'image')
    const stored = sha(r.shelf.bytes('backup.tar'))
    await silent(r, () => taking(r), 'E_STATE', /only the way back/)
    await silent(r, () => r.session.reseal(unitFiles(2)), 'E_STATE', /only the way back/)
    r.session.flashStarted()
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image'), 'E_SESSION')
    await silent(r, () => taking(r), 'E_STATE', /only the way back/)
    expect(r.record.text).toBe('writing')
    expect(sha(r.shelf.bytes('backup.tar'))).toBe(stored)
  })

  test('once writing began, no way back is accepted and no new permission is given', async () => {
    const r = await rig()
    const { permit, accepted } = await ready(r)
    await r.session.echo.write(permit, 'system_b', 'image')
    await silent(r, () => r.session.acceptWayBack(accepted, r.upload), 'E_STATE', /only the way back/)
    await silent(r, () => r.session.permit(accepted), 'E_STATE', /only the way back/)
  })

  test('a start from the flash with only an attach leaves a new reading', async () => {
    const r = await rig()
    const { accepted } = await reopening(r)
    r.session.flashStarted()
    await silent(r, () => r.session.echo.attach(accepted), 'E_SESSION')
    expect(r.record.text).toBe('attached')
    await r.session.check(await takingAgain(r))
  })

  test('an attach does not take writing back to attached, neither here nor in the storage', async () => {
    const r = await rig()
    const { permit, accepted } = await ready(r)
    await r.session.echo.write(permit, 'system_b', 'image')
    await restarted(r, '22222222-2222-4222-8222-222222222222')
    await r.session.echo.attach(accepted)
    expect(r.record.writes).toEqual(['attached', 'writing'])
    expect(r.record.text).toBe('writing')
    expect(r.session.phase()).toBe('writing')
  })

  test.each(['attach', 'write'])('that cannot be written stops the %s before it is sent', async (stage) => {
    const r = await rig()
    const use = stage === 'attach'
      ? await accepting(r).then(({ accepted }) => () => r.session.echo.attach(accepted))
      : await permitting(r).then(({ permit }) => () => r.session.echo.access(permit))
    r.record.broken = true
    await silent(r, use, 'E_DISK', /could not keep a note/)
    r.record.broken = false
    await use()
  })

  test('can be finished only while writing, and then nothing more is sent', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    await silent(r, () => r.session.finished(accepted), 'E_STATE', /Nothing was being written/)
    await writingAll(r, permit)
    await r.session.finished(accepted)
    await silent(r, () => r.session.echo.write(permit, 'system_b', 'image'), 'E_STATE', /Everything was written/)
    await silent(r, () => r.session.echo.attach(accepted), 'E_STATE', /Everything was written/)
    await silent(r, () => r.session.finished(accepted), 'E_STATE', /Nothing was being written/)
    expect(r.record.writes).toEqual(['attached', 'writing', 'written'])
  })

  test('cannot be finished after the lock was lost', async () => {
    const r = await rig()
    const { permit, accepted } = await permitting(r)
    await writingAll(r, permit)
    await r.locks.steal()
    await silent(r, () => r.session.finished(accepted), 'E_TAB')
    expect(r.record.text).toBe('writing')
  })
})

describe('the one lock', () => {
  const open = (env: LockEnvironment, record: SessionRecord = memory()) =>
    openSession(env, { rules: whole.rules, record, vault: vaultsOf(emptyShelf(), whole).open, download: () => {} })

  test('lets one session be, until it is closed', async () => {
    const env: LockEnvironment = { navigator: { locks: lockWorld() } }
    const first = await open(env)
    await refused(open(env), 'E_TAB', /another tab/)
    await first.close()
    await tick()
    const second: Session = await open(env)
    await second.close()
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
    await silent(r, () => taking(r), 'E_TAB')
    await silent(r, () => r.session.connect(r.soft.od), 'E_TAB')
    await silent(r, () => taking(r), 'E_TAB')
    expect(r.store.made).toEqual([])
  })

  test('is freed when the opening fails', async () => {
    const locks = lockWorld()
    const env: LockEnvironment = { navigator: { locks } }
    const broken = { read: () => { throw new Error('no record') }, write: async () => {} } as unknown as SessionRecord
    await expect(open(env, broken)).rejects.toThrow('no record')
    await tick()
    expect(locks.held()).toBe(false)
    await (await open(env)).close()
  })

  test('that is lost while the record is read ends the opening', async () => {
    const locks = lockWorld()
    const env: LockEnvironment = { navigator: { locks } }
    const record: SessionRecord = { read: () => new Promise(() => {}), write: async () => {} }
    const opening = open(env, record).then(() => 'opened', (error: Stop) => error.code)
    await tick()
    await locks.steal()
    expect(await soon(opening)).toBe('E_TAB')
    expect(locks.held()).toBe(false)
  })
})

describe('the record of the session in the private storage', () => {
  type Failure = 'open' | 'transaction' | 'store'

  const storage = (failure?: Failure) => {
    const kept = new Map<string, unknown>()
    const seen = { durability: [] as unknown[], closed: 0 }
    const later = (run: () => void): void => void setTimeout(run, 0)
    const failed = new DOMException('no', 'UnknownError')
    const request = (result: unknown, broken = false) => {
      const made = { result, error: failed, onsuccess: () => {}, onerror: () => {}, onupgradeneeded: () => {} }
      later(() => (broken ? made.onerror() : (made.onupgradeneeded(), made.onsuccess())))
      return made
    }
    const database = {
      createObjectStore: () => {},
      close: () => void seen.closed++,
      transaction: (_: string, __: string, options: { durability: string }) => {
        seen.durability.push(options.durability)
        const transaction = {
          error: failed,
          oncomplete: () => {},
          onabort: () => {},
          objectStore: () => ({
            get: (key: string) => request(kept.get(key), failure === 'store'),
            put: (value: string, key: string) => {
              if (!failure) kept.set(key, value)
              return request(key, failure === 'store')
            },
          }),
        }
        setTimeout(() => (failure ? transaction.onabort() : transaction.oncomplete()), 5)
        return transaction
      },
    }
    return { kept, seen, factory: () => ({ open: () => request(database, failure === 'open') }) as unknown as IDBFactory }
  }

  test('is nothing while nothing was noted, and then what was noted last, on the disk before the step goes on', async () => {
    const { factory, seen } = storage()
    const record = privateRecord(factory)
    expect(await record.read()).toBeNull()
    await record.write('attached')
    await record.write('writing')
    expect(await record.read()).toBe('writing')
    expect(new Set(seen.durability)).toEqual(new Set(['strict']))
    expect(seen.closed).toBe(4)
  })

  test.each(['open', 'transaction', 'store'] as const)('that fails at its %s is an error, not nothing', async (failure) => {
    const { factory } = storage(failure)
    await expect(privateRecord(factory).read()).rejects.toMatchObject({ name: 'UnknownError' })
    await expect(privateRecord(factory).write('writing')).rejects.toMatchObject({ name: 'UnknownError' })
  })

  test('with something else in it counts as writing', async () => {
    const { factory, kept } = storage()
    for (const other of [null, 5, {}, '']) {
      kept.set('phase', other)
      expect(phaseOf(await privateRecord(factory).read())).toBe('writing')
    }
  })
})

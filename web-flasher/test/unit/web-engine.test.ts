import { describe, expect, test, vi } from 'vitest'
import { SYSTEM } from '../../src/core/package'
import { bytesSource } from '../../src/core/store'
import { noise } from '../../testkit/archive'
import { knownEcho } from '../../testkit/known-echo'
import { moving } from '../../testkit/moved-block'
import { softUnit } from '../../testkit/soft-unit'
import { fakeShelf } from '../../testkit/vault-shelf'
import { codeOf, CONFIRM, webRig, WIFI, type Options } from '../../testkit/web-rig'
import { endView } from '../../src/ui/simple/keys'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))
vi.mock('../../shared/plan.json', async (original) => (await import('../../testkit/small-plan')).small(await original(), { cache: 2 }))

const echo = knownEcho()
const CHECK = { go: 'check', confirm: CONFIRM } as const
const CLEAN = { written: false, installed: false }

const rigWith = (options: Options = {}) => {
  const unit = softUnit(echo)
  return { ...webRig(unit, options), unit }
}

describe('the straight path', () => {
  test.each(['countin', 'dialog'] as const)('goes from the first contact to the report of the reserve system, way %s', async (way) => {
    const r = rigWith({ way })
    await r.install()
    expect(r.simple()).toMatchObject({ screen: 'done', problem: null, result: { started: true, reserve: 'checked', name: expect.stringMatching(/^opendot-[0-9a-f]{6}$/) } })
    expect(r.person.seen.filter((at) => at === 'done' || at.startsWith('plug/'))).toEqual([
      ...['connect', 'backed-up', 'checked', 'start'].flatMap((why) => [`plug/${why}/unplug`, `plug/${why}/wait`, `plug/${why}/replug`]),
      'done',
    ])
    expect(r.unit.commands.filter((line) => line.startsWith('write')).map((line) => line.split(' ').slice(0, 2).join(' '))).toEqual([
      'write system_b', 'write boot_b', 'write cache', 'write system_a', 'write boot_a', 'write cache', 'write-pair /run/od1/files/uboot_a.fit',
    ])
    expect(await codeOf(r.go({ go: 'backup' }))).toBe('E_STATE')
  })

  test('a browser that forgets the factory loader asks for one more power cut instead of the restart by itself', async () => {
    const r = rigWith({ way: 'dialog', serialNumber: false })
    await r.install()
    expect(r.simple()).toMatchObject({ screen: 'done', result: { started: true, reserve: 'checked' } })
    expect(r.person.seen.filter((at) => at.endsWith('/unplug'))).toEqual(['connect', 'backed-up', 'checked', 'checked', 'start'].map((why) => `plug/${why}/unplug`))
  })
})

test('what the page says about its work is true at that moment', async () => {
  const r = rigWith()
  const said = new Set<string>()
  const warned: string[] = []
  r.unit.faults.wrong = (job, args) => {
    if (r.simple().work?.writing) warned.push(args[0] as string)
    return job
  }
  r.client.subscribe(() => {
    const { work } = r.simple()
    if (!work) return
    said.add(`${r.record.text === 'writing' || r.record.text === 'written' ? 'after' : 'before'} ${work.part}`)
  })
  await r.install()
  expect(said).toContain('after verify')
  expect(said).not.toContain('before verify')
  for (const part of ['stored-copy', 'saved-file', 'comparing']) expect(said).toContain(`before ${part}`)
  expect([...said].filter((line) => /copying|reading-again/.test(line))).toEqual([])
  expect(warned).toEqual(['access', 'provision', 'baseline', ...Array<string>(6).fill('write'), 'write-pair'])
})

describe('before the first contact', () => {
  test('a page without a key to check a release does nothing at all', async () => {
    const r = rigWith({ keys: [] })
    for (const wanted of [CHECK, { go: 'allow' }, { go: 'unplugged' }, { go: 'backup' }, { go: 'install', ...WIFI }, { go: 'save' }, { go: 'retry' }] as const) {
      expect(await codeOf(r.act(wanted))).toBe('E_RELEASE')
    }
    expect(r.simple()).toMatchObject({ screen: 'check', release: { state: 'none' } })
    expect(r.world.log).toEqual([])
  })

  test('every point has to be confirmed on the page that is shown', async () => {
    const r = rigWith()
    expect(await codeOf(r.act({ go: 'check', confirm: ['unit'] }))).toBe('E_CONFIRM')
    expect(await codeOf(r.client.act({ type: 'simple', rev: 999, do: CHECK }))).toBe('E_STATE')
    expect(await codeOf(r.act({ go: 'backup' }))).toBe('E_STATE')
    expect(r.simple()).toMatchObject({ screen: 'check', problem: { code: 'E_STATE' } })
    expect(r.world.log).toEqual([])
  })

  test('a refused release stops the first contact and can be tried again', async () => {
    let good = false
    const r = rigWith({ release: (files) => (good ? files : Promise.reject(Object.assign(new Error('another key')))) })
    expect(await codeOf(r.act(CHECK))).not.toBe('passed')
    expect(r.simple()).toMatchObject({ screen: 'check', release: { state: 'refused' } })
    good = true
    await r.act({ go: 'retry' })
    expect(r.simple()).toMatchObject({ screen: 'check', problem: null, release: { state: 'ready' } })
    expect(r.world.log).toEqual([])
  })

  test.each([['writing', 'E_SESSION'], ['written', 'E_INSTALLED']] as const)('an earlier installation with the note %s is not started again', async (note, code) => {
    const r = rigWith({ note })
    expect(await codeOf(r.act(CHECK))).toBe(code)
    expect(r.simple()).toMatchObject({ screen: 'stopped', problem: { code }, web: { written: true } })
    expect(await codeOf(r.act(CHECK))).toBe('E_STATE')
    expect(r.world.log).toEqual([])
  })
})

describe('a note that the page cannot read', () => {
  const notes: [string, { text: string | null }][] = [
    ['the browser refuses it', { get text(): string { throw new Error('blocked') } }],
    ['it has an unknown word', { text: 'a later version' }],
  ]

  test.each(notes)('%s: nothing begins, and no earlier installation is claimed', async (_, record) => {
    const r = rigWith({ kept: { shelf: fakeShelf(), record } })
    expect(await codeOf(r.act(CHECK))).toBe('E_NOTE')
    expect(r.simple()).toMatchObject({ screen: 'check', problem: { code: 'E_NOTE' }, web: { written: false } })
    expect(r.world.log).toEqual([])
  })
})

describe('the forms on the way', () => {
  test('a wrong Wi-Fi password and a wrong file are asked for again, and nothing opens the flash', async () => {
    const r = rigWith()
    await r.act(CHECK)
    expect(r.simple().screen).toBe('backup')
    await r.act({ go: 'backup' })
    expect(await codeOf(r.act({ go: 'install', ssid: WIFI.ssid, password: 'short' }))).toBe('E_KEYS')
    expect(r.simple()).toMatchObject({ screen: 'install', problem: { code: 'E_KEYS' } })
    await r.act({ go: 'install', ...WIFI })
    expect(r.simple()).toMatchObject({ screen: 'second', web: { file: 'save' }, untouched: true })
    expect(await codeOf(r.show(new Blob(['x'])))).toBe('E_STATE')
    await r.act({ go: 'save' })
    expect(await codeOf(r.show(new Blob(['another file'])))).toBe('E_FILE')
    expect(r.simple()).toMatchObject({ screen: 'second', web: { file: 'show' }, problem: { code: 'E_FILE' }, untouched: true })
    expect(r.unit.commands).toEqual([])
  })

  test.each(['save', 'show'] as const)('a working copy that the browser lost at %s ends the installation with a next step', async (at) => {
    const r = rigWith()
    await r.toSecond()
    if (at === 'show') await r.act({ go: 'save' })
    r.shelf.fail = ({ kind }) => (kind === 'file' ? 'NotReadableError' : null)
    if (at === 'show') r.shelf.fail = () => 'NotReadableError'
    expect(await codeOf(at === 'save' ? r.act({ go: 'save' }) : r.show())).toBe('E_DISK')
    expect(r.simple()).toMatchObject({ screen: 'stopped', problem: { code: 'E_DISK' }, web: { written: false } })
    expect(endView(r.simple().problem as NonNullable<ReturnType<typeof r.simple>['problem']>, CLEAN)).toMatchObject({ again: true })
    expect(r.unit.commands).toEqual([])
  })

  test('a storage that stopped before the saved file is shown ends the installation', async () => {
    const r = rigWith()
    await r.toSecond()
    await r.act({ go: 'save' })
    r.breakStorage()
    expect(await codeOf(r.show())).not.toBe('passed')
    expect(r.simple()).toMatchObject({ screen: 'stopped', web: { written: false } })
    expect(r.unit.commands).toEqual([])
  })

  test('closing the page ends the waiting', async () => {
    const r = rigWith()
    r.person.cuts = false
    const work = codeOf(r.go(CHECK))
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(r.simple().screen).toBe('plug')
    await r.client.close()
    expect(await work).toBe('E_STATE')
  })
})

test('the page shows how far the search for a moved identity block is', async () => {
  const r = rigWith()
  await r.toSecond()
  await r.act({ go: 'save' })
  moving(r.unit.soft, r.rules)
  const seen: number[][] = []
  r.client.subscribe(() => {
    const { work } = r.simple()
    if (work?.part === 'preparing' && work.total > 0) seen.push([work.done, work.total])
  })
  await r.show()
  const { size } = echo.manifest.mtds.find(({ index }) => index === r.rules.device.ubiMtd) as { size: number }
  expect(seen[0]).toEqual([0, size])
  expect(r.simple().screen).toBe('done')
})

test('a file of the release that changed after the backup was made is not written', async () => {
  const unit = softUnit(echo)
  const changed = (role: string): boolean => role === SYSTEM && unit.commands.some((line) => line.startsWith('baseline '))
  const r = webRig(unit, {
    release: (files) => ({ ...files, open: async (role) => (changed(role) ? bytesSource(noise(8192, 77)) : files.open(role)) }),
  })
  expect(await codeOf(r.install())).toBe('E_HASH')
  expect(r.simple().screen).toBe('stopped')
  expect(unit.commands.at(-1)).toMatch(/^baseline /)
})

import { fileURLToPath } from 'node:url'
import { afterAll, beforeAll, describe, expect, test, vi } from 'vitest'
import { makeAccess } from '../../src/core/access'
import { sha, type Bytes } from '../../src/core/bytes'
import { OPENS, type Accepted, type Permit } from '../../src/core/gate'
import { Od1 } from '../../src/core/od1'
import { FIT, SYSTEM } from '../../src/core/package'
import { plan, type RecordSpec } from '../../src/core/plan'
import { buildId, planRecord, recordImage } from '../../src/core/record'
import { bytesSource } from '../../src/core/store'
import { chosenFile } from '../../src/host/chosen'
import { openSession, type Session } from '../../src/host/session'
import { openVault } from '../../src/host/vault'
import { keeper } from '../../src/host/vault.worker'
import { DeviceUnit } from '../../testkit/device-unit'
import { memory, picking } from '../../testkit/gate-rig'
import { releaseFiles } from '../../testkit/release-kit'
import { channelTo, fakeShelf } from '../../testkit/vault-shelf'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))

const script = fileURLToPath(new URL('../../../tools/usb-flasher/opendot-flash.sh', import.meta.url))

const RECORDS: RecordSpec[] = [{ offset: 1, active: 'b', a: null, b: 'new' }, { offset: 2, active: 'b', a: 'new', b: 'new' }]

type Step = keyof typeof OPENS

const settingsOf = (path: string): string => (path.startsWith('techo5-linux') ? 'access' : path.startsWith('opendot') ? 'provision' : path)

const holdings = (unit: DeviceUnit): Record<string, string> => {
  const held = (name: string): string => (unit.torn(name) ? `torn ${sha(new Uint8Array(unit.half(name)))}` : sha(new Uint8Array(unit.volume(name))))
  const volumes = unit.rules.volumes.filter(({ name }) => name !== 'userdata').map(({ name }) => [name, held(name)])
  return { ...Object.fromEntries(volumes), ...unit.userdata() }
}

const changes = (before: Record<string, string>, after: Record<string, string>): string[] => {
  const names = [...new Set([...Object.keys(before), ...Object.keys(after)])].filter((name) => before[name] !== after[name])
  return [...new Set(names.map(settingsOf))].sort()
}

class Installation {
  readonly unit: DeviceUnit
  readonly files: Map<string, Bytes>
  readonly record = memory()
  session!: Session
  accepted!: Accepted
  permit!: Permit
  od!: Od1

  constructor(unit: DeviceUnit) {
    this.unit = unit
    this.files = unit.kit().files
  }

  async connect(): Promise<void> {
    this.od = new Od1(await this.unit.open(), this.unit.tuning)
    await this.od.start()
    await this.session.connect(this.od, true)
  }

  async begin(): Promise<void> {
    const { unit, files } = this
    const { signed, open } = releaseFiles(unit.rules, unit.kit())
    const access = await makeAccess('Test network', 'a long passphrase')
    for (const [name, data] of Object.entries(access)) files.set(name, data)
    const shelf = fakeShelf()
    const saved: Blob[] = []
    this.session = await openSession({ navigator: { locks: { request: async (_name: string, _options: unknown, run: (lock: object) => unknown) => run({}) } } } as never, {
      rules: unit.rules, record: this.record, download: (file) => void saved.push(file),
      vault: () => openVault(() => {
        const view = shelf.view()
        return channelTo(keeper(view, unit.rules), view.release)
      }),
    })
    await this.connect()
    const { session } = this
    const recognised = await session.recognise(await session.check(await session.read({ signed, open, draw: async () => access })))
    await session.save(recognised)
    this.accepted = await session.accept(recognised, chosenFile(picking(new File([await (saved[0] as Blob).arrayBuffer()], 'saved.tar'))))
    await session.echo.attach(this.accepted)
    const loaders = await session.loaders(this.accepted)
    await this.put('factory/uboot_a.bin', loaders.uboot_a)
    await this.put('factory/uboot_b.bin', loaders.uboot_b)
    await session.acceptWayBack(this.accepted, (list) => this.put('factory/sums', list))
    await this.restart()
    this.permit = await session.permit(this.accepted)
  }

  async restart(): Promise<void> {
    this.unit.power()
    await this.connect()
    await this.session.echo.attach(this.accepted)
  }

  async put(name: string, data: Bytes): Promise<string> {
    await this.od.remove(name)
    await this.od.put(name, bytesSource(data))
    return this.od.path(name)
  }

  private async image(role: string): Promise<string> {
    return this.put('image', this.files.get(role) as Bytes)
  }

  private recordOf(at: number): Bytes {
    const build = buildId(this.files.get(SYSTEM) as Bytes)
    return recordImage(planRecord(RECORDS[at] as RecordSpec, 0, { oldA: '', oldB: '', newA: build, newB: build }))
  }

  async write(step: Step, at = 0): Promise<{ code: number | null; lines: string[] }> {
    const { session: { echo }, permit, od } = this
    if (step === 'access') {
      await od.remove('access')
      for (const [name, data] of this.files) if (name.startsWith('access/')) await this.put(name, data)
      return echo.access(permit, od.path('access'))
    }
    if (step === 'provision') {
      await od.remove('saved.tar')
      await this.put('stage/api.key', this.files.get('stage/api.key') as Bytes)
      return echo.provision(permit, od.path('stage'), od.path('saved.tar'))
    }
    if (step === 'baseline') {
      await od.remove('first.tar')
      return echo.baseline(permit, od.path('first.tar'))
    }
    if (step === 'cache') {
      const data = this.recordOf(at)
      return echo.record(permit, await this.put('image', data), data)
    }
    if (step === 'write-pair') {
      return echo.writePair(permit, await this.put('a.fit', this.files.get('uboot_a') as Bytes), await this.put('b.fit', this.files.get('uboot_b') as Bytes))
    }
    return echo.write(permit, step, await this.image(step.startsWith('system') ? SYSTEM : FIT))
  }
}

const ORDER: [Step, number, string[]][] = [
  ['access', 0, []], ['provision', 0, []], ['baseline', 0, []],
  ['system_b', 0, ['system_b']], ['boot_b', 0, ['boot_b']], ['cache', 0, ['cache']],
  ['system_a', 0, ['system_a']], ['boot_a', 0, ['boot_a']], ['cache', 1, ['cache']],
  ['write-pair', 0, ['uboot_a', 'uboot_b']],
]

describe('the gate beside the real script on the Echo', () => {
  let run: Installation

  beforeAll(async () => {
    run = new Installation(new DeviceUnit(undefined, undefined, script))
    plan.flashTools.push(sha(new Uint8Array(run.unit.file('root/bin/opendot-flash'))))
    await run.begin()
  }, 300000)

  afterAll(() => run.unit.dispose())

  test('the search for an earlier installation changes nothing', async () => {
    const before = holdings(run.unit)
    await run.session.echo.untouched(run.permit)
    expect(changes(before, holdings(run.unit))).toEqual([])
  })

  test.each(ORDER)('%s %i: what the script changes is what the gate holds for open, and every power cut in it can be gone on from', async (step, at, cuts) => {
    const opens = [...OPENS[step]].sort()
    const before = holdings(run.unit)
    for (const volume of cuts) {
      run.unit.faults({ tear: { volume } })
      const start = holdings(run.unit)
      await expect(run.write(step, at)).rejects.toMatchObject({ code: 'E_LINK' })
      expect(changes(start, holdings(run.unit)).filter((name) => !(opens as string[]).includes(name))).toEqual([])
      await run.restart()
      run.permit = await run.session.proceed(run.accepted)
    }
    const outcome = await run.write(step, at)
    expect(outcome.code, outcome.lines.join('\n')).toBe(0)
    expect(changes(before, holdings(run.unit))).toEqual(opens)
    await run.restart()
    run.permit = await run.session.proceed(run.accepted)
  })

  test('the whole is finished', async () => {
    await run.session.finished(run.accepted)
    expect(run.record.text).toBe('written')
  })
})

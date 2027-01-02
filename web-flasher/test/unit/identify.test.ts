import { afterAll, beforeAll, describe, expect, test } from 'vitest'
import { concat, crcRaw, hasher, hex, padded, sha, utf8, view, type Bytes } from '../../src/core/bytes'
import { compatReport } from '../../src/core/compat'
import { identify, known, wayBack, type Identity, type VerifiedBackup } from '../../src/core/identify'
import { LEB, plan } from '../../src/core/plan'
import { Stop } from '../../src/core/stop'
import { RAW_PEB } from '../../src/core/ubi'
import { discard, dumped, factoryUnit, generate, shippedByPython, temporary, type Case, type Echo, type Made } from '../../testkit/synthetic-echo'
import { be, uboot } from './fit'
import { idOf, LAYOUT, peb, toRaw, volumeTable } from './ubi-image'

const IDS = [
  'partitions', 'bl2-copies', 'bl2-build', 'volume-table', 'tee-equal', 'tee-version', 'scp-equal', 'scp-version', 'mcupm-equal',
  'mcupm-version', 'rollback-uboot_a', 'rollback-uboot_b', 'rollback-tee1', 'rollback-tee2', 'misc', 'identity',
]

const CASES = String.raw`
    ("good", lambda c: None),
    ("two_configurations", lambda c: c.fill("uboot_b", T.fit(TWO, TWO))),
    ("rollback_three", lambda c: c.fill("uboot_a", T.fit(struct.pack(">I", 3)))),
    ("rollback_one", lambda c: c.fill("tee2", T.fit(struct.pack(">I", 1)))),
    ("rollback_mixed", lambda c: c.fill("uboot_b", T.fit(TWO, struct.pack(">I", 3)))),
    ("rollback_none", lambda c: c.fill("tee1", T.fit())),
    ("rollback_long", lambda c: c.fill("uboot_a", T.fit(b"\0" * 3 + b"\2" + bytes(4)))),
    ("rollback_cut", lambda c: c.fill("uboot_a", T.fit(TWO)[:90])),
    ("rollback_token", lambda c: c.fill("uboot_a", T.fit(TWO, extra=struct.pack(">I", 7)))),
    ("misc_unsuccessful", lambda c: c.choose(0x3F, 0x3E)),
    ("misc_no_record", lambda c: c.choose(0x8F, 0x8E, b"\0ABC")),
    ("misc_unmapped", lambda c: c.new.erase(c.new.where("misc"))),
    ("bl2_one_differs", low([4])),
    ("bl2_unknown", low(T.tool.BL2_MTDS)),
    ("tee_differs", flip("tee2", 1)),
    ("tee_unknown", flip("tee1", 1)),
    ("scp_differs", flip("scp_b", 1)),
    ("scp_unknown", flip("scp_a", 1)),
    ("mcupm_differs", flip("mcupm_b", 1)),
    ("mcupm_unknown", flip("mcupm_a", 1)),
    ("partition_name", partitions),
    ("upd_marker", table(7, dict(marker=1))),
    ("table_name", table(6, dict(name="misd"))),
    ("table_size", table(7, dict(lebs=4))),
    ("table_type", table(7, dict(kind=2))),
    ("table_extra", extra_volume),
    ("table_crc", flip("table", 1, 3)),
    ("table_one_copy", lambda c: c.new.erase(c.new.where("table", 1))),
    ("table_unequal", flip("table", 1, -1)),
    ("uboot_unmapped", lambda c: c.new.erase(c.new.where("uboot_a"))),
    ("torn_uboot", torn("uboot_a")),
    ("torn_newer_copy", newer),
    ("older_copy", older),
    ("uncorrectable_tee", ecc("tee1")),
    ("uncorrectable_elsewhere", ecc("system_a")),
`

const UNUSABLE = String.raw`
    ("zeros", identity(bytes(T.LEB))),
    ("ones", identity(b"\xff" * T.LEB)),
    ("unmapped", lambda c: c.new.erase(c.new.where("idme_nand"))),
    ("noise", identity(hashlib.shake_128(b"noise").digest(T.LEB))),
    ("no_magic", identity(idme(magic=b"beefdead2.1"))),
    ("no_address", identity(idme(name=b"serial"))),
    ("zero_address", identity(idme(value=b"000000000000"))),
    ("group_address", identity(idme(value=b"010000000001"))),
    ("short_address", identity(idme(value=b"0200"))),
    ("cut_record", identity(idme()[:40].ljust(T.LEB, b"\xff"))),
    ("torn", torn("idme_nand")),
    ("uncorrectable", ecc("idme_nand")),
`

const ALONE: [string, string, string[]][] = [
  ['partitions', 'partitions', ['partitions']],
  ['bl2_copies', 'low([4])', ['bl2-copies']],
  ['bl2_build', 'low(T.tool.BL2_MTDS)', ['bl2-build']],
  ['volume_table', 'table(7, dict(marker=1))', ['volume-table']],
  ['tee_equal', 'flip("tee2", 1)', ['tee-equal']],
  ['tee_version', 'both(flip("tee1", 1), flip("tee2", 1))', ['tee-version']],
  ['scp_equal', 'flip("scp_b", 1)', ['scp-equal']],
  ['scp_version', 'both(flip("scp_a", 1), flip("scp_b", 1))', ['scp-version']],
  ['mcupm_equal', 'flip("mcupm_b", 1)', ['mcupm-equal']],
  ['mcupm_version', 'both(flip("mcupm_a", 1), flip("mcupm_b", 1))', ['mcupm-version']],
  ['rollback_a', 'lambda c: c.fill("uboot_a", T.fit(struct.pack(">I", 3)))', ['rollback-uboot_a']],
  ['rollback_b', 'lambda c: c.fill("uboot_b", T.fit(TWO, struct.pack(">I", 3)))', ['rollback-uboot_b']],
  ['rollback_tee', 'rollback_both', ['rollback-tee1', 'rollback-tee2']],
  ['misc', 'lambda c: c.choose(0x3F, 0x3E)', ['misc']],
  ['identity', 'identity(bytes(T.LEB))', ['identity']],
]

const USABLE: [string, string][] = [
  ['colons', String.raw`identity(idme(value=b"02:00:00:00:00:0A\n"))`],
  ['wifi_mac_addr', 'identity(idme(name=b"wifi_mac_addr"))'],
  ['wifi_mac', 'identity(idme(name=b"wifi_mac"))'],
  ['terminated', String.raw`identity(idme(value=b"020000000001\0junk"))`],
  ['second_record', 'identity(records(record(b"serial", b"X1"), record(b"mac_addr", b"020000000001")))'],
]

const REFUSED_IDENTITY: [string, string][] = [
  ['not_hex', 'identity(idme(value=b"02000000000g"))'],
  ['long_address', 'identity(idme(value=b"02000000000100"))'],
  ['empty_name', 'identity(records(record(b"", b""), record(b"mac_addr", b"020000000001")))'],
  ['beyond_the_end', String.raw`identity(records(record(b"mac_addr", b"020000000001\0", size=0xffffffff)))`],
  ['last_record', 'identity(records(record(b"serial", b"", size=T.LEB - 16 - 28 - 10)))'],
]

const TABLES: [string, string, string][] = [
  ['alignment', 'patched((0, 1), 7, 7, 2)', 'volume boot_a has another name, size or type'],
  ['data_pad', 'patched((0, 1), 7, 11, 1)', 'volume boot_a has another name, size or type'],
  ['second_marker', 'patched((1,), 7, 13, 1)', 'the two copies of the volume table differ'],
  ['second_layout', 'patched((1,), 6, 12, 2)', 'volume misc has another name, size or type'],
  ['wrong_crc_in_both', 'both(flip("table", 0, 171), flip("table", 1, 171))', 'a copy is missing or a record has a wrong CRC'],
  ['no_first_copy', 'lambda c: c.new.erase(c.new.where("table", 0))', 'a copy is missing or a record has a wrong CRC'],
]

const EXTRA: [string, string][] = [
  ...ALONE.map(([name, change]): [string, string] => [name, change]),
  ...USABLE,
  ...REFUSED_IDENTITY,
  ...TABLES.map(([name, change]): [string, string] => [name, change]),
  ['misc_torn', 'torn("misc")'],
  ['second_twin_unread', 'ecc("tee2")'],
  ['shorter_twin', 'shorter_twin'],
  ['ecc_of_another_partition', 'lambda c: c.new.ecc.__setitem__(0, [c.new.where("tee1") * T.PEB])'],
  ['whole', 'lambda c: None'],
]

const failed = (identity: Identity): string[] => identity.checks.filter((check) => !check.ok).map((check) => check.id)

const detail = (identity: Identity, id: string): string | undefined => identity.checks.find((check) => check.id === id)?.detail

const judged = (echo: Echo): Promise<Identity> => identify(echo.rules, echo)

const named = (made: Made, name: string): Case => made.cases.find((one) => one.name === name) as Case

const roots: string[] = []

const made = (cases: string): { root: string; made: Made } => {
  const root = temporary()
  roots.push(root)
  return { root, made: generate(root, cases) }
}

afterAll(() => roots.forEach(discard))

describe('identification against the Python tool', () => {
  test('every check agrees with the python tool', async () => {
    const dumps = made(CASES)
    expect(dumps.made.cases).toHaveLength(35)
    const seen = new Set<string>()
    for (const one of dumps.made.cases) {
      const { name } = one
      const identity = await judged(dumped(dumps.root, dumps.made, one))
      expect(identity.checks.map((check) => check.id), name).toEqual(IDS)
      const ours = identity.checks.map((check) => check.ok)
      const readable = !name.startsWith('table_') || one.ok[3] === true
      expect(ours[15], name).toBe(readable)
      if (one.code === 2) {
        expect(ours.slice(0, 15).slice(0, one.ok.length), name).toEqual(one.ok)
        expect(known(identity), name).toBe(false)
      } else {
        expect(ours.slice(0, 15), name).toEqual(one.ok)
        expect(known(identity), name).toBe(one.code === 0)
      }
      failed(identity).forEach((id) => seen.add(id))
      if (identity.fingerprint !== null) expect(identity.fingerprint, name).toBe(one.idme)
      if (name === 'good') {
        expect(known(identity), JSON.stringify(identity.checks)).toBe(true)
        expect(identity.fingerprint).not.toBeNull()
      }
      for (const check of identity.checks) {
        expect(check.detail, name).not.toContain(one.idme)
        expect(check.detail, name).not.toContain('SERIAL')
      }
    }
    expect([...seen].sort()).toEqual([...IDS].sort())
  })

  test('only loader a is taken', async () => {
    const dumps = made('    ("loader_b", lambda c: c.choose(0x3E, 0x8F)),')
    const one = dumps.made.cases[0] as Case
    expect(one.code).toBe(0)
    expect(failed(await judged(dumped(dumps.root, dumps.made, one)))).toEqual(['misc'])
  })

  test('an identity that cannot be used is no fingerprint', async () => {
    const dumps = made(UNUSABLE)
    expect(dumps.made.cases).toHaveLength(12)
    for (const one of dumps.made.cases) {
      const identity = await judged(dumped(dumps.root, dumps.made, one))
      expect(failed(identity), one.name).toContain('identity')
      expect(identity.fingerprint, one.name).toBeNull()
      expect(known(identity), one.name).toBe(false)
      if (one.name === 'unmapped') expect(detail(identity, 'identity')).toBe('the identity volume is not mapped')
    }
  })

  test('the shipped values are those of the python tool', () => {
    const tool = shippedByPython()
    const firmware = tool.known as Record<string, string>
    expect(plan.known.partitions.map(({ name, bytes }) => [name, bytes])).toEqual(tool.partitions)
    expect(plan.volumes.map(({ name, lebs }) => [name, lebs])).toEqual(tool.volumes)
    expect(tool.bl2).toBe(plan.known.bl2Prefix)
    expect(firmware.tee1).toBe(plan.known.firmware.tee)
    expect(firmware.scp_a).toBe(plan.known.firmware.scp)
    expect(firmware.mcupm_a).toBe(plan.known.firmware.mcupm)
    expect(tool.rollback).toBe(plan.antiRollbackVersion)
  })
})

describe('a factory unit of the software Echo', () => {
  test.each([undefined, 'has-techo5', 'has-record'])('passes every check (%s)', async (fault) => {
    const { echo, unit } = factoryUnit(fault)
    const identity = await judged(echo)
    expect(known(identity), JSON.stringify(identity.checks)).toBe(true)
    expect(identity.fingerprint).toBe(unit)
  })

  test.each([
    ['other-bl2', ['bl2-build']],
    ['other-tee', ['tee-version']],
    ['rollback-3', ['rollback-uboot_a', 'rollback-uboot_b']],
    ['misc-b', ['misc']],
    ['misc-not-successful', ['misc']],
    ['upd-marker', ['volume-table']],
  ])('%s fails its checks only', async (fault, wanted) => {
    expect(failed(await judged(factoryUnit(fault).echo))).toEqual(wanted)
  })

  test('one volume table is not enough', async () => {
    const identity = await judged(factoryUnit('one-table').echo)
    expect(known(identity)).toBe(false)
    expect(failed(identity)[0]).toBe('volume-table')
  })
})

describe('identification, one refusal at a time', () => {
  let root = ''
  let dumps: Made
  const echoOf = (name: string): Echo => dumped(root, dumps, named(dumps, name))

  beforeAll(() => {
    const generated = made(EXTRA.map(([name, change]) => `    ("${name}", ${change}),`).join('\n'))
    root = generated.root
    dumps = generated.made
  })

  test.each(ALONE)('%s fails alone', async (name, _, wanted) => {
    expect(failed(await judged(echoOf(name)))).toEqual(wanted)
  })

  test('the ids are those of the report for an unsupported Echo', async () => {
    const identity = await judged(echoOf('whole'))
    const report = compatReport({ checks: identity.checks.map((check) => check.id), release: null, system: 'linux', browser: 'firefox' })
    const listed = report.split('Checks that differ:\n\n')[1]?.split('\n')
    expect(listed).toEqual(identity.checks.map((check) => `- ${check.id}`))
  })

  test.each(USABLE)('the identity %s is usable', async (name) => {
    const identity = await judged(echoOf(name))
    expect(failed(identity)).toEqual([])
    expect(identity.fingerprint).toBe(named(dumps, name).idme)
  })

  test.each(REFUSED_IDENTITY)('the identity %s is not usable', async (name) => {
    const identity = await judged(echoOf(name))
    expect(failed(identity)).toEqual(['identity'])
    expect(identity.fingerprint).toBeNull()
  })

  test.each(TABLES)('a volume table with %s is refused', async (name, _, wanted) => {
    const identity = await judged(echoOf(name))
    expect(detail(identity, 'volume-table')).toBe(wanted)
    expect(failed(identity)).toEqual(IDS.slice(3).filter((id) => !id.startsWith('bl2')))
  })

  test('places of corrected errors in another partition damage no volume', async () => {
    expect(failed(await judged(echoOf('ecc_of_another_partition')))).toEqual([])
  })

  test('an Echo is known only when there are checks and all of them pass', () => {
    const good = { id: 'misc', ok: true, detail: '' }
    expect(known({ checks: [], fingerprint: null, unclear: [] })).toBe(false)
    expect(known({ checks: [good, { ...good, ok: false }], fingerprint: null, unclear: [] })).toBe(false)
    expect(known({ checks: [good], fingerprint: null, unclear: [] })).toBe(true)
  })

  test('a torn misc volume is not read', async () => {
    const identity = await judged(echoOf('misc_torn'))
    expect(failed(identity)).toEqual(['misc'])
    expect(detail(identity, 'misc')).toBe('cannot be read soundly from the backup')
  })

  test('twins of which the second cannot be read are not equal', async () => {
    const identity = await judged(echoOf('second_twin_unread'))
    expect(failed(identity)).toEqual(['tee-equal', 'rollback-tee2'])
    expect(detail(identity, 'tee-equal')).toBe('tee1 and tee2: cannot be read soundly from the backup')
  })

  test('twins of another length are not equal', async () => {
    const echo = echoOf('shorter_twin')
    const tee2 = echo.rules.volumes.find((volume) => volume.name === 'tee2') as { lebs: number }
    tee2.lebs = 2
    const identity = await judged(echo)
    expect(failed(identity)).toContain('tee-equal')
    expect(detail(identity, 'tee-equal')).toBe('tee1 and tee2: different')
  })

  test.each(['index', 'name', 'size', 'erase', 'write', 'oob'] as const)('a partition with another %s is noticed', async (field) => {
    const echo = echoOf('whole')
    const mtd = echo.manifest.mtds[0] as Record<typeof field, number | string>
    mtd[field] = field === 'name' ? 'other' : (mtd[field] as number) + 1
    expect(failed(await judged(echo))).toEqual(['partitions'])
  })

  test('a ninth partition is noticed', async () => {
    const echo = echoOf('whole')
    echo.manifest.mtds.push({ ...(echo.manifest.mtds[0] as Echo['manifest']['mtds'][number]), index: 8 })
    expect(failed(await judged(echo))).toEqual(['partitions'])
  })

  test('a partition that the list lacks is noticed', async () => {
    const echo = echoOf('whole')
    echo.rules.known.partitions.push({ name: 'p8', bytes: 8192 })
    expect(failed(await judged(echo))).toEqual(['partitions'])
  })

  const relisted = (echo: Echo): Echo => {
    for (const part of echo.manifest.parts) part.sha256 = sha(echo.pieces.get(`${part.mtd}/${part.index}`) as Uint8Array)
    return echo
  }

  test('a cut piece of the flash stops before any result', async () => {
    const echo = echoOf('whole')
    echo.pieces.set('7/0', (echo.pieces.get('7/0') as Uint8Array).subarray(0, 100))
    await expect(judged(relisted(echo))).rejects.toMatchObject({ code: 'E_BACKUP', message: 'The backup is cut off.' })
  })

  test('a list without the flash partition stops', async () => {
    const echo = echoOf('whole')
    echo.manifest.mtds.length = 7
    await expect(judged(echo)).rejects.toMatchObject({ code: 'E_BACKUP', message: expect.stringContaining('not complete') })
  })

  const forged = (change: (head: Uint8Array) => void, spoil: (head: Uint8Array) => void = () => undefined, copy = 1): Echo => {
    const echo = echoOf('whole')
    const { page, oob, peb } = echo.rules.limits
    const rawPage = page + oob
    const rawPeb = (peb / page) * rawPage
    const pieces = [...echo.pieces].filter(([name]) => name.startsWith('7/')).map(([, data]) => data)
    const blocks = pieces.flatMap((piece) => Array.from({ length: piece.length / rawPeb }, (_, i) => piece.subarray(i * rawPeb, (i + 1) * rawPeb)))
    const head = (block: Uint8Array): Uint8Array => block.subarray(2048, 2112)
    const misc = blocks.find((block) => view(head(block)).getUint32(0) === 0x55424921 && view(head(block)).getUint32(8) === 6) as Uint8Array
    const free = blocks.find((block) => head(block).every((byte) => byte === 0xff)) as Uint8Array
    free.set(misc)
    free.set([0x3f, 0x3e], rawPage + 0x360 + 5)
    const data = Array.from({ length: peb / page - 1 }, (_, i) => free.subarray((i + 1) * rawPage, (i + 1) * rawPage + page))
    const whole = new Uint8Array(data.length * page)
    data.forEach((part, i) => whole.set(part, i * page))
    const vid = head(free)
    const at = view(vid)
    vid[6] = copy
    at.setUint32(20, whole.length)
    at.setUint32(32, crcRaw(whole))
    at.setBigUint64(40, 1000000n)
    change(vid)
    at.setUint32(60, crcRaw(vid.subarray(0, 60)))
    spoil(vid)
    return relisted(echo)
  }

  test('a newer copy of a block is the one that counts', async () => {
    expect(failed(await judged(forged(() => undefined)))).toEqual(['misc'])
    expect(failed(await judged(forged((vid) => view(vid).setUint32(32, 0), undefined, 0)))).toEqual(['misc'])
  })

  test('a newer copy that is not sound is passed over', async () => {
    expect(failed(await judged(forged((vid) => view(vid).setUint32(32, 0))))).toEqual([])
    expect(failed(await judged(forged((vid) => view(vid).setUint32(20, 0xffffffff))))).toEqual([])
    expect(failed(await judged(forged((vid) => (vid[4] = 2))))).toEqual([])
    expect(failed(await judged(forged(() => undefined, (vid) => (vid[63] = (vid[63] as number) ^ 1))))).toEqual([])
  })
})

interface Copy {
  volume: string
  lnum: number
  data: Uint8Array
  sqnum: bigint
  badEc?: boolean
}

const filled = (value: number): Uint8Array => new Uint8Array(1000).fill(value)

const le = (value: number): Bytes => {
  const out = new Uint8Array(4)
  view(out).setUint32(0, value, true)
  return out
}

const fixed = (value: string): Bytes => {
  const out = new Uint8Array(16)
  out.set(utf8(value))
  return out
}

const identityOf = (address: string): Bytes => concat(fixed('beefdeed2.1'), fixed('mac_addr'), le(address.length), new Uint8Array(8), utf8(address))

const miscOf = (first: number, second: number): Bytes => concat(new Uint8Array(0x360), Uint8Array.from([0, 0x41, 0x42, 0x42, 1, first, second, 0]))

const FIT = uboot(be(2))
const MISC = miscOf(0x8f, 0x8e)
const UNSUCCESSFUL = miscOf(0x3f, 0x3e)

const CONTENT: [string, number, Uint8Array][] = [
  ['uboot_a', 0, FIT], ['uboot_b', 0, FIT], ['tee1', 0, FIT], ['tee2', 0, FIT], ['scp_a', 0, filled(0x51)], ['scp_b', 0, filled(0x51)],
  ['mcupm_a', 0, filled(0x52)], ['mcupm_b', 0, filled(0x52)], ['misc', 0, MISC], ['idme_nand', 0, identityOf('020000000001')],
  ['boot_a', 0, filled(0x61)], ['boot_b', 0, filled(0x62)], ['system_a', 0, filled(0x63)], ['system_b', 1, filled(0x64)], ['cache', 2, filled(0x65)],
]

const BLOCKS: Copy[] = [
  { volume: 'layout', lnum: 0, data: volumeTable(), sqnum: 1n },
  { volume: 'layout', lnum: 1, data: volumeTable(), sqnum: 2n },
  ...CONTENT.map(([volume, lnum, data], i) => ({ volume, lnum, data, sqnum: BigInt(100 + i) })),
]

const without = (volume: string): Copy[] => BLOCKS.filter((copy) => copy.volume !== volume)

const flashBlock = ({ volume, lnum, data, sqnum, badEc }: Copy): Uint8Array => {
  const out = peb(7, { volume: volume === 'layout' ? LAYOUT : idOf(volume), lnum, sqnum, data })
  out.copyWithin(2048, 64, 128)
  out.fill(0xff, 64, 128)
  view(out).setUint32(16, 2048)
  view(out).setUint32(60, crcRaw(out.subarray(0, 60)) ^ (badEc ? 1 : 0))
  return out
}

const volumeData = (name: string, copies: Copy[] = BLOCKS): Uint8Array[] => {
  const lebs = plan.volumes.find((volume) => volume.name === name)?.lebs as number
  return Array.from({ length: lebs }, (_, lnum) => {
    const data = padded(LEB)
    const held = copies.find((copy) => copy.volume === name && copy.lnum === lnum)
    if (held) data.set(held.data)
    return data
  })
}

const volumeSha = (name: string): string => {
  const hash = hasher()
  for (const data of volumeData(name)) hash.update(data)
  return hex(hash.digest())
}

const synthetic = (copies: Copy[] = BLOCKS, ecc: number[] = []) => {
  const { peb: size, page, oob, nandChunk } = plan.limits
  const step = (nandChunk / size) * RAW_PEB
  const raw = toRaw(copies.map(flashBlock))
  const loader = new Uint8Array(page + oob).fill(0x42)
  const mtds = Array.from({ length: plan.device.mtdCount }, (_, index) => ({
    index, size: index === plan.device.ubiMtd ? copies.length * size : size, erase: size, write: page, oob, name: `mtd${index}`,
  }))
  const part = (mtd: number, index: number, data: Uint8Array, places: number[]) => ({
    mtd, index, offset: index * nandChunk, length: 0, bytes: data.length, sha256: sha(data), ecc: places, boot: 'boot',
  })
  const parts = [
    ...mtds.slice(0, -1).map(({ index }) => part(index, 0, loader, [])),
    ...Array.from({ length: Math.ceil(raw.length / step) }, (_, index) => part(plan.device.ubiMtd, index, raw.subarray(index * step, (index + 1) * step), index === 0 ? ecc : [])),
  ]
  const held = async (mtd: number, index: number): Promise<Uint8Array> =>
    mtd === plan.device.ubiMtd ? raw.subarray(index * step, (index + 1) * step) : loader
  let reader = held
  const rules = structuredClone(plan)
  const whole = (name: string): string => sha(concat(...volumeData(name)))
  rules.known = {
    partitions: mtds.map(({ name, size: bytes }) => ({ name, bytes })),
    bl2Prefix: sha(loader.subarray(0, page)).slice(0, 16),
    firmware: { tee: whole('tee1'), scp: whole('scp_a'), mcupm: whole('mcupm_a') },
  }
  const backup: VerifiedBackup = { manifest: { version: 1, mtds, parts, complete: true }, piece: (mtd, index) => reader(mtd, index) }
  return {
    rules,
    backup,
    raw,
    reading: (next: typeof held): void => {
      reader = next
    },
  }
}

const recognised = async (copies?: Copy[], ecc?: number[]) => {
  const echo = synthetic(copies, ecc)
  const identity = await identify(echo.rules, echo.backup)
  expect(known(identity), JSON.stringify(identity.checks)).toBe(true)
  return { ...echo, identity }
}

const TWO_VERSIONS = { code: 'E_BASELINE', message: expect.stringContaining('two versions of a part of the flash') }
const NOT_RECOGNISED = { code: 'E_BASELINE', message: expect.stringContaining('not recognised') }

describe('the volumes for the way back', () => {
  const OLDER: Copy = { volume: 'misc', lnum: 0, data: UNSUCCESSFUL, sqnum: 50n }

  test('are the seven that are written, each whole, and the identity block', async () => {
    const copies = [...BLOCKS, OLDER]
    const { backup, identity } = await recognised(copies)
    const found = await wayBack(backup, identity)
    expect(Object.keys(found.volumes)).toEqual(plan.writable)
    for (const name of plan.writable) expect(found.volumes[name], name).toBe(volumeSha(name))
    expect(found.idmePeb).toBe(copies.findIndex((copy) => copy.volume === 'idme_nand'))
  })

  const newer = (volume: string, lnum: number, data?: Uint8Array): Copy => ({
    volume, lnum, sqnum: 1000n, badEc: true, data: data ?? (BLOCKS.find((copy) => copy.volume === volume && copy.lnum === lnum)?.data as Uint8Array),
  })

  test.each([
    newer('idme_nand', 0, identityOf('020000000002')),
    newer('boot_b', 0, filled(0x99)),
    newer('layout', 1),
    ...CONTENT.filter(([volume]) => volume !== 'idme_nand' && volume !== 'boot_b').map(([volume, lnum]) => newer(volume, lnum)),
  ])('two copies of $volume $lnum that the two readings take differently are refused', async (copy) => {
    const { backup, identity } = await recognised([...BLOCKS, copy])
    await expect(wayBack(backup, identity)).rejects.toMatchObject(TWO_VERSIONS)
  })

  test.each([
    ['layout', 0, 'second'], ['misc', 0, 'second'], ['boot_b', 0, 'second'], ['idme_nand', 0, 'second'], ['misc', 0, 'first'],
  ] as const)('two copies of %s %i with the same sequence number are refused when the %s one has a damaged erase header', async (volume, lnum, which) => {
    const held = BLOCKS.find((copy) => copy.volume === volume && copy.lnum === lnum) as Copy
    const damaged = { ...held, badEc: true }
    const { backup, identity } = await recognised(which === 'second' ? [...BLOCKS, damaged] : [damaged, ...BLOCKS])
    await expect(wayBack(backup, identity)).rejects.toMatchObject(TWO_VERSIONS)
  })

  test('the same number in a volume that is not used does not matter', async () => {
    const other = { volume: 'persist', lnum: 0, data: filled(0x11), sqnum: 700n }
    const { backup, identity } = await recognised([...BLOCKS, other, { ...other, badEc: true }])
    await expect(wayBack(backup, identity)).resolves.toMatchObject({ recorded: false })
  })

  test('the identity that was judged is the one of the newer copy', async () => {
    const data = identityOf('020000000002')
    const { identity } = await recognised([...BLOCKS, newer('idme_nand', 0, data)])
    expect(identity.fingerprint).toBe(sha(concat(data, padded(LEB - data.length))))
  })

  test('a block that only one reading sees is refused', async () => {
    const copies = BLOCKS.map((copy) => (copy.volume === 'system_b' ? { ...copy, badEc: true } : copy))
    const { backup, identity } = await recognised(copies)
    await expect(wayBack(backup, identity)).rejects.toMatchObject(TWO_VERSIONS)
  })

  test('nothing is made from an Echo that is not known', async () => {
    const echo = synthetic()
    echo.rules.known.firmware.tee = sha(new Uint8Array(0))
    const identity = await identify(echo.rules, echo.backup)
    expect(known(identity)).toBe(false)
    await expect(wayBack(echo.backup, identity)).rejects.toMatchObject(NOT_RECOGNISED)
    expect(() => Object.assign(identity.checks.find((check) => !check.ok) as object, { ok: true })).toThrow(TypeError)
    expect(() => Object.assign(identity, { fingerprint: 'x' })).toThrow(TypeError)
  })

  test('a result that identification did not give, or gave for another backup, is refused', async () => {
    const { backup, identity } = await recognised()
    await expect(wayBack(backup, structuredClone(identity))).rejects.toMatchObject(NOT_RECOGNISED)
    await expect(wayBack(synthetic().backup, identity)).rejects.toMatchObject(NOT_RECOGNISED)
  })

  test('a block that could not be read without errors is refused', async () => {
    const at = BLOCKS.findIndex((copy) => copy.volume === 'system_b')
    const { backup, identity } = await recognised(BLOCKS, [at * plan.limits.peb])
    await expect(wayBack(backup, identity)).rejects.toMatchObject({
      code: 'E_BASELINE', message: expect.stringContaining('could not be read without errors'),
    })
  })

  test('a piece that is shorter than the partition says is refused', async () => {
    const { rules, backup, raw, reading } = synthetic()
    const cut = raw.subarray(0, 3 * RAW_PEB)
    const { ubiMtd } = plan.device
    const loader = await backup.piece(0, 0)
    reading(async (mtd) => (mtd === ubiMtd ? cut : loader))
    backup.manifest.parts.forEach((part) => part.mtd === ubiMtd && (part.sha256 = sha(cut)))
    await expect(identify(rules, backup)).rejects.toMatchObject({ code: 'E_BACKUP', message: 'The backup is cut off.' })
  })

  const CHANGED = { code: 'E_BACKUP', message: expect.stringContaining('not the one that was checked') }

  test.each(['uboot_a', 'idme_nand'])('bytes of %s that change after the identification are refused', async (volume) => {
    const { backup, identity, raw } = await recognised()
    const at = BLOCKS.findIndex((copy) => copy.volume === volume) * RAW_PEB + RAW_PEB - 1000
    raw[at] = (raw[at] as number) ^ 1
    await expect(wayBack(backup, identity)).rejects.toMatchObject(CHANGED)
    for (const part of backup.manifest.parts) part.sha256 = sha(await backup.piece(part.mtd, part.index))
    await expect(wayBack(backup, identity)).rejects.toMatchObject(CHANGED)
  })

  test('a piece that the list does not have is refused', async () => {
    const { rules, backup } = synthetic()
    backup.manifest.parts = backup.manifest.parts.filter((part) => part.mtd !== plan.device.ubiMtd)
    await expect(identify(rules, backup)).rejects.toMatchObject(CHANGED)
  })

  test('an error of the piece reader gives a fixed sentence, a stop of it stays', async () => {
    const fixedSentence = { code: 'E_BACKUP', message: 'A piece of the backup could not be read.' }
    const broken = async (): Promise<never> => {
      throw new Error('/somewhere/private')
    }
    const stopped = async (): Promise<never> => {
      throw new Stop('E_DISK', 'The disk is gone.')
    }
    const { backup, identity, rules, reading } = await recognised()
    reading(broken)
    await expect(wayBack(backup, identity)).rejects.toMatchObject(fixedSentence)
    await expect(identify(rules, backup)).rejects.toMatchObject(fixedSentence)
    reading(stopped)
    await expect(wayBack(backup, identity)).rejects.toMatchObject({ code: 'E_DISK', message: 'The disk is gone.' })
  })

  test.each([
    ['older first', [false, true]],
    ['newer first', [true, false]],
  ])('sequence numbers next to each other above 2^53, %s', async (_, order) => {
    const two = (newest: Uint8Array, oldest: Uint8Array): Copy[] => [
      ...without('misc'),
      ...order.map((isNewer) => ({ volume: 'misc', lnum: 0, sqnum: 2n ** 53n + (isNewer ? 1n : 0n), data: isNewer ? newest : oldest })),
    ]
    await recognised(two(MISC, UNSUCCESSFUL))
    const echo = synthetic(two(UNSUCCESSFUL, MISC))
    expect(failed(await identify(echo.rules, echo.backup))).toEqual(['misc'])
  })

  test('of equal sequence numbers the first in the flash is judged and no way back is made', async () => {
    const two = (first: Uint8Array, second: Uint8Array): Copy[] => [
      ...without('misc'),
      ...[first, second].map((data) => ({ volume: 'misc', lnum: 0, sqnum: 500n, data })),
    ]
    const { backup, identity } = await recognised(two(MISC, UNSUCCESSFUL))
    await expect(wayBack(backup, identity)).rejects.toMatchObject({ code: 'E_BASELINE', message: expect.stringContaining('same sequence number') })
    const echo = synthetic(two(UNSUCCESSFUL, MISC))
    expect(failed(await identify(echo.rules, echo.backup))).toEqual(['misc'])
  })
})

import { describe, expect, test } from 'vitest'
import { crcRaw, hex, sha, unhex, utf8 } from '../../src/core/bytes'
import { antiRollback, properties } from '../../src/core/fdt'
import { wifiPacket } from '../../src/core/improv'
import { buildId, encodeRecord, readRecord, recordImage, decodeRecord } from '../../src/core/record'
import { parseReport } from '../../src/core/report'
import { squashfs, vectors } from './vectors'

describe('golden vectors', () => {
  test('the bootctl slot record', () => {
    for (const v of vectors.slotRecord) {
      const record = { seq: v.seq, active: v.active, flags: v.flags, maxFail: v.maxFail, buildA: v.buildA, buildB: v.buildB }
      expect(hex(encodeRecord(record, BigInt(v.commitTime)))).toBe(v.hex)
      expect(decodeRecord(unhex(v.hex))).toEqual(record)
    }
  })

  test('the golden record is the one from the brief', () => {
    expect(vectors.slotRecord[0]?.hex).toBe(
      '4f44425201004000070000000107030000e46667000000006745230100000000efcdab89000000000000000000000000000000000000000000000000f1826916',
    )
  })

  test('build ids', () => {
    for (const v of vectors.buildIds) {
      const data = squashfs(v.used, v.total, v.mul, v.add)
      expect(sha(data)).toBe(v.sha256)
      expect(buildId(data)).toBe(v.buildId)
    }
  })

  test('records made from inputs', () => {
    const systems = { a: squashfs(5000, 8192, 13, 1), b: squashfs(96, 4096, 7, 3) }
    for (const v of vectors.records) {
      const ids = { a: v.bootable.includes('a') ? buildId(systems.a) : '0000000000000000', b: v.bootable.includes('b') ? buildId(systems.b) : '0000000000000000' }
      const record = { seq: v.seq, active: v.active, flags: v.flags, maxFail: 3, buildA: ids.a, buildB: ids.b }
      expect(ids.a).toBe(v.buildA)
      expect(ids.b).toBe(v.buildB)
      expect(hex(encodeRecord(record))).toBe(v.record)
      const image = recordImage(record)
      expect(sha(image)).toBe(v.imageSha256)
      expect(readRecord(image)).toEqual(record)
    }
  })

  test('a build id that is not 8 bytes is refused', () => {
    const good = '0123456789abcdef'
    const record = { seq: 1, active: 'a' as const, flags: 1, maxFail: 3, buildA: good, buildB: good }
    for (const bad of ['', '0123456789abcd', `${good}01`]) {
      expect(() => encodeRecord({ ...record, buildA: bad })).toThrow('bad build')
      expect(() => encodeRecord({ ...record, buildB: bad })).toThrow('bad build')
    }
  })

  test('device tree walks', () => {
    for (const v of vectors.fdt) {
      const walked = properties(unhex(v.hex)).map((p) => ({ path: p.path, name: p.name, valueHex: hex(p.value) }))
      expect(walked).toEqual(v.properties)
      expect(antiRollback(unhex(v.hex))).toEqual(v.antiRollback)
    }
  })

  test('od1 checksum of the arguments', () => {
    for (const v of vectors.od1) expect(sha(utf8(v.args)).slice(0, 8)).toBe(v.sum)
  })

  test('wifi packets', () => {
    for (const v of vectors.wifi) expect(hex(wifiPacket(v.ssid, v.password))).toBe(v.packet)
  })

  test('report lines', () => {
    for (const v of vectors.reports) {
      expect(parseReport(v.line, v.nonce)).toEqual({
        slot: v.slot, reason: v.reason, trial: v.trial, seq: v.seq, fit: v.fit, uboot: v.uboot, boot: v.boot, up: v.up, mac: v.mac,
      })
    }
  })

  test('the UBI checksum', () => {
    for (const v of vectors.ubiCrc) expect(crcRaw(unhex(v.hex)).toString(16).padStart(8, '0')).toBe(v.crc)
  })
})

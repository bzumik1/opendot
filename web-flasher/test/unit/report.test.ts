import { describe, expect, test } from 'vitest'
import { sha, utf8 } from '../../src/core/bytes'
import { judgeReport, parseReport, reportCommand } from '../../src/core/report'
import type { Expect } from '../../src/core/plan'

const NONCE = '0123456789abcdef'
const FIT = 'ab'.repeat(32)
const BOOT = '11111111-2222-3333-4444-555555555555'
const MAC = 'cd'.repeat(32)
const hexOf = (text: string): string => [...new TextEncoder().encode(text + '\0')].map((byte) => byte.toString(16).padStart(2, '0')).join('')

const line = (over: Partial<Record<string, string>> = {}, nonce = NONCE, damage = false): string => {
  const f = { slot: hexOf('a').slice(0, 2), reason: hexOf('normal'), trial: '00000000', seq: '00000007', fit: FIT, uboot: 'none', boot: BOOT, up: '42', mac: MAC, ...over }
  const body = `${nonce} slot=${f.slot} reason=${f.reason} trial=${f.trial} seq=${f.seq} fit=${f.fit} uboot=${f.uboot} boot=${f.boot} up=${f.up} mac=${f.mac}`
  const sum = sha(utf8(body)).slice(0, 8)
  return `OPENDOT-REPORT 1 ${body} sum=${damage ? '00000000' : sum}`
}

const expectFor = (over: Partial<Expect> = {}): Expect => ({ slot: 'a', trial: 0, reasons: ['normal'], seq: 0, fit: 'a', fitRequired: false, ...over }) as Expect
const known = { seq: 7, fits: { a: FIT, b: null } as never, boots: [] as string[], mac: MAC, pair: null }

describe('start report', () => {
  test('parses a good line, also when the terminal broke it', () => {
    const report = parseReport(line(), NONCE)
    expect(report).toMatchObject({ slot: 'a', reason: 'normal', trial: 0, seq: 7, fit: FIT, boot: BOOT, up: 42, mac: MAC })
    const broken = line().replace(/(.{40})/g, '$1\r\n')
    expect(parseReport(broken, NONCE).seq).toBe(7)
  })

  test('refuses garbage, a bad sum, the wrong nonce and none values', () => {
    expect(() => parseReport('hello', NONCE)).toThrow('not a complete report')
    expect(() => parseReport(line({}, NONCE, true), NONCE)).toThrow('changed')
    expect(() => parseReport(line({}, 'fedcba9876543210'), NONCE)).toThrow('another session')
    expect(() => parseReport(line({ slot: 'none' }), NONCE)).toThrow('no slot')
    expect(() => parseReport(line({ reason: 'none' }), NONCE)).toThrow('no start reason')
    expect(() => parseReport(line({ slot: '63' }), NONCE)).toThrow('unknown slot')
    expect(() => parseReport(line({ trial: 'zz' }), NONCE)).toThrow()
    expect(parseReport(line({ fit: 'none' }), NONCE).fit).toBeNull()
  })

  test('the command carries the nonce', () => {
    const command = reportCommand(NONCE)
    expect(command).toContain(NONCE)
    expect(command).not.toContain('NONCE')
  })

  test('judges every mismatch', () => {
    const good = parseReport(line(), NONCE)
    expect(() => judgeReport(good, expectFor(), known)).not.toThrow()
    expect(() => judgeReport(good, expectFor(), { ...known, mac: 'ee'.repeat(32) })).toThrow('another Echo')
    expect(() => judgeReport(good, expectFor(), { ...known, boots: [BOOT] })).toThrow('already reported')
    expect(() => judgeReport(good, expectFor({ slot: 'b' }), known)).toThrow('expected was slot B')
    expect(() => judgeReport(good, expectFor({ trial: 1 }), known)).toThrow('no trial start')
    expect(() => judgeReport(parseReport(line({ trial: '00000001' }), NONCE), expectFor(), known)).toThrow('still in a trial')
    expect(() => judgeReport(good, expectFor({ reasons: ['cold'] }), known)).toThrow('start reason')
    expect(() => judgeReport(good, expectFor({ seq: 1 }), known)).toThrow('start record')
    expect(() => judgeReport(parseReport(line({ fit: 'cd'.repeat(32) }), NONCE), expectFor(), known)).toThrow('another boot image')
    expect(() => judgeReport(parseReport(line({ fit: 'none' }), NONCE), expectFor({ fitRequired: true }), known)).toThrow('no fit-sha256')
    expect(() => judgeReport(parseReport(line({ fit: 'none' }), NONCE), expectFor(), known)).not.toThrow()
    expect(() => judgeReport(good, expectFor({ fit: 'b' as never }), known)).not.toThrow()
    expect(() => judgeReport(good, expectFor({ fit: 'b' as never, fitRequired: true }), known)).toThrow('proves nothing')
  })

  test('copy B is named before everything else that is wrong with the start', () => {
    const pair = { a: 'a'.repeat(64), b: 'b'.repeat(64) }
    const code = (uboot: string, over: object = {}, fitRequired = true): string => {
      try {
        const report = parseReport(line({ uboot: hexOf(uboot), fit: 'none' }), NONCE)
        judgeReport(report, expectFor({ slot: 'b', trial: 1, reasons: ['cold'], seq: 5, fitRequired }), { ...known, pair, ...over })
        return ''
      } catch (error) {
        return (error as { code: string }).code
      }
    }
    expect(code(pair.b)).toBe('E_COPY_B')
    expect(code(pair.a)).toBe('E_REPORT')
    expect(code(pair.b, { boots: [BOOT] })).toBe('E_REPORT')
    expect(code(pair.b, { mac: 'ee'.repeat(32) })).toBe('E_REPORT')
    expect(code(pair.b, {}, false)).toBe('E_REPORT')
  })

  test('the build of U-Boot must be the one that was written', () => {
    const pair = { a: '1a'.repeat(32), b: '2b'.repeat(32) }
    const judge = (uboot: string, other: typeof pair | null, fitRequired = true): (() => void) => () =>
      judgeReport(parseReport(line({ uboot }), NONCE), expectFor({ fitRequired }), { ...known, pair: other })
    expect(parseReport(line({ uboot: hexOf(pair.a) }), NONCE).uboot).toBe(pair.a)
    expect(parseReport(line(), NONCE).uboot).toBeNull()
    expect(judge(hexOf(pair.a), pair)).not.toThrow()
    expect(judge('none', null)).not.toThrow()
    expect(judge(hexOf(pair.b), pair)).toThrow('copy A does not start')
    expect(judge(hexOf('3c'.repeat(32)), pair)).toThrow('another U-Boot')
    expect(judge('none', pair)).toThrow('another U-Boot')
    expect(judge(hexOf(pair.a), null)).toThrow('without a stamp')
    for (const uboot of ['none', hexOf(pair.b)]) expect(judge(uboot, pair, false)).not.toThrow()
  })
})

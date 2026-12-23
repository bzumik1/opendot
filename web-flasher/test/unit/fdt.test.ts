import { describe, expect, test } from 'vitest'
import { be, build, tree, uboot } from './fit'
import { antiRollback, everyConfigurationDeclares, fdtHeader, fdtSize, isFit, properties } from '../../src/core/fdt'

describe('flat device tree reader', () => {
  test('reads a property and the anti-rollback value', () => {
    const data = build(1)
    expect(isFit(data)).toBe(true)
    expect(properties(data)[0]?.name).toBe('anti-rollback-version')
    expect(antiRollback(data)).toEqual([2])
  })

  test('a node name of unusual bytes hides nothing', () => {
    const structure = [...be(1), ...Array<number>(20).fill(0x80), 0, 0, 0, 0, ...[3, 4, 0, 3, 4, 2, 9].flatMap(be)]
    const names = [...new TextEncoder().encode('anti-rollback-version'), 0]
    const strings = 40 + structure.length
    const header = [0xd00dfeed, strings + names.length, 40, strings, 0, 17, 16, 0, names.length, structure.length].flatMap(be)
    expect(antiRollback(Uint8Array.from([...header, ...structure, ...names]))).toEqual([3])
  })

  test('refuses data that is cut off at every length', () => {
    const data = build(2)
    for (let length = 0; length < data.length; length++) {
      const cut = data.subarray(0, length)
      if (length < 40) expect(isFit(cut)).toBe(false)
      else expect(() => properties(cut)).toThrow()
    }
  })

  test('refuses a bad magic, a tiny size and a missing end token', () => {
    expect(() => fdtSize(new Uint8Array(64))).toThrow('not a FIT')
    const small = build(1)
    small[7] = 8
    small[6] = 0
    expect(() => properties(small)).toThrow('bad FIT size')
    expect(() => properties(build(1, be(2), false))).toThrow()
  })

  test('refuses trees that are too deep', () => {
    expect(() => properties(build(33))).toThrow('too deep')
    expect(() => properties(build(32))).not.toThrow()
  })

  test('refuses a wrong length of the anti-rollback value', () => {
    expect(() => antiRollback(build(1, [0, 0, 2]))).toThrow('bad anti-rollback-version')
    expect(() => antiRollback(build(1, [0, 0, 0, 0, 2]))).toThrow('bad anti-rollback-version')
  })

  test('refuses unknown tokens and a property that runs past the end', () => {
    const data = build(1)
    const token = 40 + 8
    data[token + 3] = 7
    expect(() => properties(data)).toThrow()
    const long = build(1)
    long[40 + 8 + 4 + 3] = 0xff
    expect(() => properties(long)).toThrow('cut off')
  })
})

describe('the checks of the flasher kit', () => {
  const two = be(2)

  test('the header must fit the file', () => {
    const good = uboot(two)
    expect(fdtHeader(good).total).toBe(good.length)
    const wrong = (at: number, value: number): Uint8Array => {
      const data = Uint8Array.from(good)
      data.set(be(value), at)
      return data
    }
    expect(() => fdtHeader(wrong(4, good.length + 1))).toThrow('cut off')
    expect(() => fdtHeader(wrong(20, 16))).toThrow('another version')
    for (const [at, value] of [[8, 36], [8, 42], [12, 36], [32, good.length], [36, good.length]] as const) {
      expect(() => fdtHeader(wrong(at, value)), `${at}`).toThrow('bad FIT header')
    }
  })

  test('every configuration must declare its own version', () => {
    expect(everyConfigurationDeclares(uboot(two))).toBe(true)
    expect(everyConfigurationDeclares(uboot(two, two))).toBe(true)
    expect(everyConfigurationDeclares(uboot(two, null))).toBe(false)
    expect(everyConfigurationDeclares(uboot(null, two))).toBe(false)
    expect(everyConfigurationDeclares(uboot())).toBe(false)
  })

  test('a version somewhere else does not count', () => {
    const version = { 'anti-rollback-version': two }
    expect(everyConfigurationDeclares(tree({ props: version }))).toBe(false)
    expect(everyConfigurationDeclares(tree({ children: { configurations: { props: version, children: { 'conf-1': {} } } } }))).toBe(false)
    expect(everyConfigurationDeclares(tree({ children: { configurations: { children: { 'conf-1': { children: { deep: { props: version } } } } } } }))).toBe(false)
    expect(everyConfigurationDeclares(tree({ children: { configurations: { children: { 'conf-2': { props: version } } } } }))).toBe(false)
  })

  test('refuses damage', () => {
    const good = uboot(two)
    const padded = (byte: number): Uint8Array => Uint8Array.from([...good, 0, 0, byte])
    expect(everyConfigurationDeclares(padded(0))).toBe(true)
    expect(() => everyConfigurationDeclares(padded(1))).toThrow('data behind the FIT')
    expect(() => everyConfigurationDeclares(tree({}, { early: two }))).toThrow('bad FIT property')
    expect(() => everyConfigurationDeclares(tree({ children: { 'a/b': {} } }))).toThrow('bad node name')
    expect(() => everyConfigurationDeclares(tree({ children: { ['n'.repeat(64)]: {} } }))).toThrow('bad node name')
    const many = Object.fromEntries(Array.from({ length: 260 }, (_, i) => [`n${i}`, {}]))
    expect(() => everyConfigurationDeclares(tree({ children: many }))).toThrow('too many parts')
    for (let length = 40; length < good.length; length++) expect(() => everyConfigurationDeclares(good.subarray(0, length))).toThrow()
  })
})

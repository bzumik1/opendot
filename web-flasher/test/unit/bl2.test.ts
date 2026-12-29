import { expect, test } from 'vitest'
import { firstCopy, type First } from '../../src/core/bl2'

const misc = (a: number, b: number): Uint8Array<ArrayBuffer> => {
  const data = new Uint8Array(4096).fill(0xff)
  data.set([0, 0x41, 0x42, 0x42, 1, a, b, 0], 0x360)
  return data
}

test.each<[number, number, First]>([
  [0x8f, 0x8e, 'a'], [0x8e, 0x8f, 'b'], [0x8f, 0x8f, 'a'], [0x8f, 0x0e, 'a'],
  [0x8e, 0x1f, 'unclear'], [0x3f, 0x3e, 'unclear'], [0x80, 0x80, 'unclear'],
])('BL2 with %i and %i begins with %s', (a, b, first) => {
  expect(firstCopy(misc(a, b))).toBe(first)
})

test('no record is unclear', () => {
  const other = misc(0x8f, 0x8e)
  other[0x360] = 1
  for (const data of [other, new Uint8Array(4096).fill(0xff), new Uint8Array(0), new Uint8Array(0x367)]) expect(firstCopy(data)).toBe('unclear')
})

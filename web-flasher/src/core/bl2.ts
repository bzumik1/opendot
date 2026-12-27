import type { Bytes } from './bytes'

export type First = 'a' | 'b' | 'unclear'

const RECORD = 0x360
const MAGIC = [0x00, 0x41, 0x42, 0x42]

export const firstCopy = (misc: Bytes): First => {
  if (misc.length < RECORD + 8 || MAGIC.some((byte, i) => misc[RECORD + i] !== byte)) return 'unclear'
  const [a, b] = [misc[RECORD + 5] as number, misc[RECORD + 6] as number]
  const [top, entry] = (b & 15) > (a & 15) ? (['b', b] as const) : (['a', a] as const)
  return (entry & 15) > 0 && (entry & 0x80) !== 0 ? top : 'unclear'
}

export const be = (value: number): number[] => [(value >>> 24) & 255, (value >>> 16) & 255, (value >>> 8) & 255, value & 255]
const pad = (bytes: number[]): number[] => {
  const out = [...bytes]
  while (out.length % 4) out.push(0)
  return out
}
const text = (value: string): number[] => [...new TextEncoder().encode(value), 0]

export const build = (nest: number, value: number[] = be(2), tail = true): Uint8Array => {
  const names = [...text('anti-rollback-version')]
  const structure: number[] = []
  for (let i = 0; i < nest; i++) structure.push(...be(1), ...pad(text(i === 0 ? '' : `n${i}`)))
  structure.push(...be(3), ...be(value.length), ...be(0), ...pad(value))
  for (let i = 0; i < nest; i++) structure.push(...be(2))
  if (tail) structure.push(...be(9))
  const offStruct = 40
  const offStrings = offStruct + structure.length
  const total = offStrings + names.length
  const header = [...be(0xd00dfeed), ...be(total), ...be(offStruct), ...be(offStrings), ...be(0), ...be(17), ...be(16), ...be(0), ...be(names.length), ...be(structure.length)]
  return Uint8Array.from([...header, ...structure, ...names])
}


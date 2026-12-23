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

export interface Node {
  props?: Record<string, number[]>
  children?: Record<string, Node>
}

export const tree = (root: Node, before: Record<string, number[]> = {}): Uint8Array => {
  const names: number[] = []
  const property = ([name, value]: [string, number[]]): number[] => {
    const at = names.length
    names.push(...text(name))
    return [...be(3), ...be(value.length), ...be(at), ...pad(value)]
  }
  const node = (name: string, { props = {}, children = {} }: Node): number[] => [
    ...be(1), ...pad(text(name)),
    ...Object.entries(props).flatMap(property),
    ...Object.entries(children).flatMap(([child, deeper]) => node(child, deeper)),
    ...be(2),
  ]
  const structure = [...Object.entries(before).flatMap(property), ...node('', root), ...be(9)]
  const strings = 40 + structure.length
  const header = [0xd00dfeed, strings + names.length, 40, strings, 0, 17, 16, 0, names.length, structure.length].flatMap(be)
  return Uint8Array.from([...header, ...structure, ...names])
}

export const uboot = (...versions: (number[] | null)[]): Uint8Array => tree({
  props: { description: text('u-boot') },
  children: {
    images: { children: { uboot: { props: { data: [1, 2, 3] } } } },
    configurations: {
      props: { default: text('conf-1') },
      children: Object.fromEntries(versions.map((value, i) => [`conf-${i + 1}`, {
        props: { description: text('one'), ...(value && { 'anti-rollback-version': value }) },
        children: { signature: { props: { algo: text('sha256,rsa2048') } } },
      }])),
    },
  },
})

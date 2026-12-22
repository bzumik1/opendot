import { hex, view } from './bytes'

export interface FdtProperty {
  path: string
  name: string
  value: Uint8Array
}

export const isFit = (data: Uint8Array): boolean => data.length >= 40 && hex(data.subarray(0, 4)) === 'd00dfeed'

export const fdtSize = (data: Uint8Array): number => {
  if (!isFit(data)) throw new Error('not a FIT')
  const size = view(data).getUint32(4)
  if (size < 40) throw new Error('bad FIT size')
  return size
}

export const properties = (data: Uint8Array): FdtProperty[] => {
  const size = fdtSize(data)
  if (size > data.length) throw new Error('the FIT is cut off')
  const at = view(data)
  const strings = at.getUint32(12)
  const end = Math.min(size, data.length)
  let offset = at.getUint32(8)
  const word = (): number => {
    if (offset + 4 > end) throw new Error('the FIT structure is cut off')
    const value = at.getUint32(offset)
    offset += 4
    return value
  }
  const string = (start: number): string => {
    let out = ''
    for (let i = start; ; i++) {
      if (i >= end || out.length > 255) throw new Error('bad string in the FIT')
      const byte = data[i] as number
      if (byte === 0) return out
      out += String.fromCharCode(byte)
    }
  }
  const path: string[] = []
  const out: FdtProperty[] = []
  for (;;) {
    const token = word()
    if (token === 1) {
      const name = string(offset)
      offset += (name.length + 4) & ~3
      path.push(name)
      if (path.length > 32) throw new Error('the FIT is too deep')
    } else if (token === 2) {
      if (path.pop() === undefined) throw new Error('bad FIT structure')
    } else if (token === 3) {
      const length = word()
      const name = string(strings + word())
      if (offset + length > end) throw new Error('a FIT property is cut off')
      out.push({ path: path.join('/') || '/', name, value: data.subarray(offset, offset + length) })
      offset += (length + 3) & ~3
    } else if (token === 9) {
      if (path.length !== 0) throw new Error('bad FIT structure')
      return out
    } else if (token !== 4) {
      throw new Error('unknown token in the FIT')
    }
  }
}

export const antiRollback = (data: Uint8Array): number[] =>
  properties(data)
    .filter((property) => property.name === 'anti-rollback-version')
    .map((property) => {
      if (property.value.length !== 4) throw new Error('bad anti-rollback-version')
      return view(property.value).getUint32(0)
    })

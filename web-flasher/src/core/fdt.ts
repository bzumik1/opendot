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

export interface FdtHeader {
  total: number
  start: number
  end: number
  names: number
  namesEnd: number
}

export const fdtHeader = (data: Uint8Array): FdtHeader => {
  const total = fdtSize(data)
  const at = view(data)
  const [start, names] = [at.getUint32(8), at.getUint32(12)]
  const [end, namesEnd] = [start + at.getUint32(36), names + at.getUint32(32)]
  if (at.getUint32(20) !== 17) throw new Error('the FIT has another version')
  if (total > data.length) throw new Error('the FIT is cut off')
  if (start < 40 || start % 4 !== 0 || end > total || names < 40 || namesEnd > total) throw new Error('bad FIT header')
  return { total, start, end, names, namesEnd }
}

export interface FdtField {
  at: number
  value: Uint8Array
}

export const strictTree = (data: Uint8Array): Map<string, Map<string, FdtField>> => {
  const { total, start, end, names, namesEnd } = fdtHeader(data)
  if (data.subarray(total).some((byte) => byte !== 0)) throw new Error('data behind the FIT')
  const at = view(data)
  const word = (offset: number): number => {
    if (offset + 4 > end) throw new Error('the FIT structure is cut off')
    return at.getUint32(offset)
  }
  const string = (from: number, limit: number): string => {
    const length = data.subarray(from, limit).indexOf(0)
    if (length < 0 || length > 255) throw new Error('bad string in the FIT')
    return String.fromCharCode(...data.subarray(from, from + length))
  }
  const nodes = new Map<string, Map<string, FdtField>>()
  const path: string[] = []
  let [offset, closed] = [start, false]
  const here = (): string => `/${path.slice(1).join('/')}`
  for (let step = 0; step < 500; step++) {
    const token = word(offset)
    if (token === 1) {
      const name = string(offset + 4, end)
      if (name.length > 63 || name.includes('/')) throw new Error('bad node name in the FIT')
      path.push(name)
      if (nodes.has(here())) throw new Error('a part of it is there twice')
      nodes.set(here(), new Map())
      offset += 4 + ((name.length + 4) & ~3)
      closed = false
    } else if (token === 2) {
      path.pop()
      offset += 4
      closed = true
      if (path.length > 0) continue
      if (word(offset) !== 9 || offset + 4 !== end) throw new Error('bad FIT structure')
      return nodes
    } else if (token === 3) {
      const length = word(offset + 4)
      const name = names + word(offset + 8)
      if (path.length === 0 || closed || offset + 12 + length > end || name >= namesEnd) throw new Error('bad FIT property')
      const fields = nodes.get(here()) as Map<string, FdtField>
      const key = string(name, namesEnd)
      if (fields.has(key)) throw new Error('a property of it is there twice')
      fields.set(key, { at: offset + 12, value: data.subarray(offset + 12, offset + 12 + length) })
      offset += 12 + ((length + 3) & ~3)
    } else if (token === 4) {
      offset += 4
    } else {
      throw new Error('unknown token in the FIT')
    }
  }
  throw new Error('the FIT has too many parts')
}

export const everyConfigurationDeclares = (data: Uint8Array): boolean => {
  const all = [...strictTree(data)].filter(([path]) => /^\/configurations\/[^/]*$/.test(path))
  return all.some(([path]) => path === '/configurations/conf-1') && all.every(([, fields]) => fields.has('anti-rollback-version'))
}

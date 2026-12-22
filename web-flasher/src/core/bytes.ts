import { sha256 } from '@noble/hashes/sha2.js'

export type Bytes = Uint8Array<ArrayBuffer>

export const hex = (data: Uint8Array): string => {
  let out = ''
  for (const byte of data) out += byte.toString(16).padStart(2, '0')
  return out
}

export const unhex = (text: string): Bytes => {
  if (text.length % 2 !== 0 || /[^0-9a-f]/.test(text)) throw new Error('not lowercase hex')
  const out = new Uint8Array(text.length / 2)
  for (let i = 0; i < out.length; i++) out[i] = parseInt(text.slice(2 * i, 2 * i + 2), 16)
  return out
}

export const utf8 = (text: string): Bytes => new Uint8Array(new TextEncoder().encode(text))
export const text = (data: Uint8Array): string => new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(data)

export const base64 = (data: Uint8Array): string => {
  let raw = ''
  for (let i = 0; i < data.length; i += 0x8000) raw += String.fromCharCode(...data.subarray(i, i + 0x8000))
  return btoa(raw)
}

export const unbase64 = (value: string): Bytes => {
  const raw = atob(value)
  const out = new Uint8Array(raw.length)
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i)
  return out
}

export const concat = (...parts: Uint8Array[]): Bytes => {
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0))
  let at = 0
  for (const part of parts) {
    out.set(part, at)
    at += part.length
  }
  return out
}

export const equal = (a: Uint8Array, b: Uint8Array): boolean =>
  a.length === b.length && a.every((byte, i) => byte === b[i])

export const sha = (data: Uint8Array): string => hex(sha256(data))
export const hasher = () => sha256.create()

export const random = (length: number): Bytes => crypto.getRandomValues(new Uint8Array(length))
export const nonce = (): string => hex(random(8))

export const padded = (length: number): Bytes => new Uint8Array(length).fill(0xff)

const TABLE = Uint32Array.from({ length: 256 }, (_, n) => {
  let c = n
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
  return c >>> 0
})

export const crcRaw = (data: Uint8Array): number => {
  let c = 0xffffffff
  for (const byte of data) c = (TABLE[(c ^ byte) & 0xff] as number) ^ (c >>> 8)
  return c >>> 0
}

export const crc32 = (data: Uint8Array): number => (crcRaw(data) ^ 0xffffffff) >>> 0

export const view = (data: Uint8Array): DataView => new DataView(data.buffer, data.byteOffset, data.byteLength)

export const clean = (value: string, limit = 200): string =>
  value
    .replace(/[\u0000-\u001f\u007f-\u009f\u200b-\u200f\u2028-\u202e\u2060-\u2069\ufeff]/g, '')
    .slice(0, limit)

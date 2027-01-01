import { ed25519 } from '@noble/curves/ed25519.js'
import { base64, concat, hex, random, sha, text, unbase64, unhex, utf8, view, type Bytes } from './bytes'
import { Stop } from './stop'

const refuse = (message: string): never => {
  throw new Stop('E_KEYS', message)
}

export const normalMac = (value: string): string => {
  const digits = value.trim().toUpperCase().replace(/[:-]/g, '')
  if (!/^[0-9A-F]{12}$/.test(digits)) refuse('A Wi-Fi address has twelve digits from 0-9 and A-F.')
  const first = parseInt(digits.slice(0, 2), 16)
  if (first & 1 || /^0+$/.test(digits)) refuse('This is not the address of one device.')
  return (digits.match(/../g) as string[]).join(':')
}

export const macHash = (nonce: string, mac: string): string => sha(utf8(nonce + mac.toLowerCase()))

export const noiseKey = (draw = random): string => {
  const key = draw(32)
  if (key.every((byte) => byte === 0)) refuse('The random source of this computer does not work.')
  return base64(key)
}

export const apiKeyFile = (mac: string, key: string): Bytes => utf8(`${mac} ${key}\n`)

export const readApiKey = (data: Uint8Array): { mac: string; key: string } => {
  const match = /^((?:[0-9A-F]{2}:){5}[0-9A-F]{2}) ([A-Za-z0-9+/]{43}=)\n$/.exec(text(data))
  if (!match) return refuse('The saved API key is damaged.')
  return { mac: match[1] as string, key: match[2] as string }
}

export const publicHex = (seed: Uint8Array): string => hex(ed25519.getPublicKey(seed))

const sshString = (data: Uint8Array): Bytes => {
  const length = new Uint8Array(4)
  view(length).setUint32(0, data.length)
  return concat(length, data)
}

const sshBlob = (key: Uint8Array): Bytes => concat(sshString(utf8('ssh-ed25519')), sshString(key))

export const sshPublic = (seed: Uint8Array): string => `ssh-ed25519 ${base64(sshBlob(ed25519.getPublicKey(seed)))}\n`

const armour = (label: string, data: Uint8Array): string =>
  `-----BEGIN ${label}-----\n${(base64(data).match(/.{1,64}/g) as string[]).join('\n')}\n-----END ${label}-----\n`

export const pkcs8 = (seed: Uint8Array): string =>
  armour('PRIVATE KEY', concat(unhex('302e020100300506032b657004220420'), seed))

export const sshPrivate = (seed: Uint8Array, draw = random): string => {
  const key = ed25519.getPublicKey(seed)
  const check = draw(4)
  const inner = concat(
    check, check, sshString(utf8('ssh-ed25519')), sshString(key), sshString(concat(seed, key)), sshString(new Uint8Array(0)),
  )
  const pad = Uint8Array.from({ length: (8 - (inner.length % 8)) % 8 }, (_, i) => i + 1)
  const none = sshString(utf8('none'))
  return armour(
    'OPENSSH PRIVATE KEY',
    concat(utf8('openssh-key-v1\0'), none, none, sshString(new Uint8Array(0)), unhex('00000001'), sshString(sshBlob(key)), sshString(concat(inner, pad))),
  )
}

export const checkHexKey = (data: Uint8Array, name: string): string => {
  const value = text(data)
  if (!/^[0-9a-f]{64}\n$/.test(value)) refuse(`${name} is not 64 lowercase hex digits and a newline.`)
  return value.slice(0, 64)
}

export const checkSshKey = (data: Uint8Array, name: string): string => {
  const value = text(data)
  const match = /^ssh-ed25519 (AAAAC3NzaC1lZDI1NTE5AAAAI[A-Za-z0-9+/]{43})\n$/.exec(value)
  if (!match || unbase64(match[1] as string).length !== 51) {
    return refuse(`${name} is not one ssh-ed25519 line without a comment.`)
  }
  return match[1] as string
}

export const checkEnrolment = (files: Record<'approver.pub' | 'controller.pub' | 'install.pub' | 'control.pub', Uint8Array>, devicePub: string): string => {
  const approver = checkHexKey(files['approver.pub'], 'approver.pub')
  const controller = checkHexKey(files['controller.pub'], 'controller.pub')
  if (approver === controller) refuse('The approver key and the controller key must differ.')
  if (approver === devicePub || controller === devicePub) refuse('The key of the Echo was given as the key of somebody else.')
  if (checkSshKey(files['install.pub'], 'install.pub') === checkSshKey(files['control.pub'], 'control.pub')) {
    refuse('install.pub and control.pub must be different keys.')
  }
  return approver
}

export const checkName = (value: string): void => {
  if (!/^[a-z0-9]([a-z0-9-]{0,29}[a-z0-9])?$/.test(value)) {
    refuse('A name has 1 to 31 lowercase letters, digits and hyphens, and starts and ends with a letter or digit.')
  }
}

export const checkSettings = (data: Bytes): void => {
  const settings = [...data].map((byte) => String.fromCharCode(byte)).join('')
  if (/(?:^|\n)[ \t\v\f\r]*--output|speaker/i.test(settings)) {
    throw new Stop('E_KEYS', 'satellite.args sets an output. Playback is on hold, so the flasher does not take it.')
  }
}

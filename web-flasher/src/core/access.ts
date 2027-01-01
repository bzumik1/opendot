import { ed25519 } from '@noble/curves/ed25519.js'
import { concat, hex, random, utf8, view, type Bytes } from './bytes'
import { apiKeyFile, noiseKey, normalMac, sshPrivate, sshPublic } from './keys'
import { Stop } from './stop'

const ROUNDS = 4096

export const ACCESS_FILES = [
  'login',
  'host.pub',
  'access/wpa_supplicant.conf',
  'access/authorized_keys',
  'access/dropbear_ed25519_host_key',
  'access/wlan-mac',
  'stage/api.key',
] as const

export type AccessFiles = Record<(typeof ACCESS_FILES)[number], Bytes>

export type Draw = (length: number) => Bytes

const refuse = (message: string): never => {
  throw new Stop('E_KEYS', message)
}

const pbkdf2 = async (phrase: Bytes, salt: Bytes): Promise<Bytes> => {
  const key = await crypto.subtle.importKey('raw', phrase, 'PBKDF2', false, ['deriveBits'])
  return new Uint8Array(await crypto.subtle.deriveBits({ name: 'PBKDF2', hash: 'SHA-1', salt, iterations: ROUNDS }, key, 256))
}

export const wifiProfile = async (ssid: string, password: string): Promise<string> => {
  const name = utf8(ssid)
  if (name.length === 0 || name.length > 32 || name.includes(0)) refuse('the network name must have 1 to 32 bytes')
  if (!/^[ -~]{8,63}$/.test(password)) refuse('the password must have 8 to 63 ASCII characters')
  const key = await pbkdf2(utf8(password), name)
  return `ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\nssid=${hex(name)}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=${hex(key)}\n}\n`
}

const word = (value: number): Bytes => {
  const out = new Uint8Array(4)
  view(out).setUint32(0, value)
  return out
}

export const dropbearHostKey = (seed: Uint8Array): Bytes =>
  concat(word(11), utf8('ssh-ed25519'), word(64), seed, ed25519.getPublicKey(seed))

export const randomMac = (draw: Draw = random): string => {
  const raw = draw(6)
  raw[0] = ((raw[0] as number) & 0xfc) | 0x02
  return `${(hex(raw).match(/../g) as string[]).join(':')}\n`
}

export const makeAccess = async (ssid: string, password: string, draw: Draw = random): Promise<AccessFiles> => {
  const wifi = await wifiProfile(ssid, password)
  const login = draw(32)
  const host = draw(32)
  const loginKey = sshPrivate(login, draw)
  const mac = randomMac(draw)
  return {
    login: utf8(loginKey),
    'host.pub': utf8(sshPublic(host)),
    'access/wpa_supplicant.conf': utf8(wifi),
    'access/authorized_keys': utf8(sshPublic(login)),
    'access/dropbear_ed25519_host_key': dropbearHostKey(host),
    'access/wlan-mac': utf8(mac),
    'stage/api.key': apiKeyFile(normalMac(mac), noiseKey(draw)),
  }
}

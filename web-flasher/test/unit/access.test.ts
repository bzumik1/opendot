import { ed25519 } from '@noble/curves/ed25519.js'
import { describe, expect, test } from 'vitest'
import { ACCESS_FILES, dropbearHostKey, makeAccess, randomMac, wifiProfile, type Draw } from '../../src/core/access'
import { base64, hex, text, unbase64, type Bytes } from '../../src/core/bytes'
import { checkSshKey, normalMac, readApiKey, sshPublic } from '../../src/core/keys'

const profile = (name: string, key: string): string =>
  `ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\nssid=${name}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=${key}\n}\n`

const NETWORK = 'the network name must have 1 to 32 bytes'
const PASSWORD = 'the password must have 8 to 63 ASCII characters'

const counting = (): Draw => {
  let next = 0
  return (length) => Uint8Array.from({ length }, () => ++next & 0xff)
}

const run = (from: number, length: number): Bytes => Uint8Array.from({ length }, (_, i) => (from + i) & 0xff)

describe('the access files', () => {
  test.each([
    ['IEEE', 'password', '49454545', 'f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e'],
    ['test network', 'correct horse', '74657374206e6574776f726b', 'e28378582c531fb09740b8325b2ce61bf707c1571e3e332424062c34cc385d0f'],
    ['Žluťoučká síť', '  spaces  inside ', 'c5bd6c75c5a56f75c48d6bc3a12073c3adc5a5', 'b5eb97ca5809165926d31e6a25aa3ffc919635796a135baec472ab2de3883af4'],
    ['Дом 2.4', '~!@#$%^&*()_+{}|:"<>?', 'd094d0bed0bc20322e34', '241de0db52357c15603d173c88e56b0532f5c2206523abe50576dbe44fbf9420'],
    ['x'.repeat(32), 'y'.repeat(63), '78'.repeat(32), 'c47779ac4d36d233665867dab7ce8864030f26d00168c7d00ea568722ef85f2a'],
    [' ', '8 chars!', '20', 'aa8b3cffdcb505656a9835f4c6d95fe7ac58436420705ecd5044a7aac69d7c99'],
  ])('the profile of %s is that of make-access', async (ssid, password, name, key) => {
    expect(await wifiProfile(ssid, password)).toBe(profile(name, key))
  })

  test.each([
    ['', '12345678', NETWORK],
    ['x'.repeat(33), '12345678', NETWORK],
    ['ž'.repeat(17), '12345678', NETWORK],
    ['a\0b', '12345678', NETWORK],
    ['net', '1234567', PASSWORD],
    ['net', '1'.repeat(64), PASSWORD],
    ['net', 'pässwords', PASSWORD],
    ['net', '1234567\n', PASSWORD],
    ['net', '1234\t5678', PASSWORD],
  ])('a bad network %j %j is refused', async (ssid, password, message) => {
    await expect(wifiProfile(ssid, password)).rejects.toMatchObject({ code: 'E_KEYS', message })
    await expect(makeAccess(ssid, password)).rejects.toMatchObject({ code: 'E_KEYS', message })
  })

  test('the files have the forms that the tool takes', async () => {
    const access = await makeAccess('net', '12345678')
    expect(Object.keys(access)).toEqual([...ACCESS_FILES])

    const wifi = text(access['access/wpa_supplicant.conf'])
    expect(wifi.endsWith('}\n') && !/[\r\0]/.test(wifi)).toBe(true)
    expect(wifi).not.toContain('12345678')

    const keys = access['access/authorized_keys']
    expect(keys).toHaveLength(81)
    checkSshKey(keys, 'authorized_keys')

    const host = access['access/dropbear_ed25519_host_key']
    expect(host).toHaveLength(83)
    expect(hex(host.subarray(0, 19))).toBe('0000000b7373682d6564323535313900000040')
    const seed = host.slice(19, 51)
    expect(host.slice(51)).toEqual(ed25519.getPublicKey(seed))
    expect(text(access['host.pub'])).toBe(sshPublic(seed))
    expect(dropbearHostKey(seed)).toEqual(host)
    expect(access['host.pub']).not.toEqual(keys)

    const body = text(access.login).split('\n').filter((line) => !line.startsWith('-----')).join('')
    const raw = unbase64(body)
    expect(text(raw.subarray(0, 15))).toBe('openssh-key-v1\0')
    const line = text(keys)
    const published = unbase64(line.split(' ')[1]?.trim() as string)
    expect(hex(raw)).toContain(hex(published))

    expect(text(access['access/wlan-mac'])).toMatch(/\n$/)

    const other = await makeAccess('net', '12345678')
    expect(other['access/dropbear_ed25519_host_key']).not.toEqual(host)
    expect(other['access/authorized_keys']).not.toEqual(keys)
    expect(other['stage/api.key']).not.toEqual(access['stage/api.key'])
  })

  test('the files follow from the random values', async () => {
    const access = await makeAccess('IEEE', 'password', counting())
    expect(await makeAccess('IEEE', 'password', counting())).toEqual(access)
    expect(Object.keys(access)).toEqual([...ACCESS_FILES])
    const login = run(1, 32)
    const host = run(33, 32)
    expect(text(access['access/authorized_keys'])).toBe(sshPublic(login))
    expect(text(access['host.pub'])).toBe(sshPublic(host))
    expect(access['access/dropbear_ed25519_host_key']).toEqual(dropbearHostKey(host))
    const address = ['46', '46', '47', '48', '49', '4a'].join(':')
    expect(text(access['access/wlan-mac'])).toBe(`${address}\n`)
    expect(text(access['stage/api.key'])).toBe(`${address.toUpperCase()} ${base64(run(75, 32))}\n`)
    expect(text(access['access/wpa_supplicant.conf'])).toBe(await wifiProfile('IEEE', 'password'))
    const inner = unbase64(text(access.login).split('\n').filter((line) => !line.startsWith('-----')).join(''))
    expect(hex(inner)).toContain(hex(login) + hex(ed25519.getPublicKey(login)))
    expect(hex(inner)).toContain(hex(run(65, 4)).repeat(2))
  })

  test('the api key belongs to the address of the new system', async () => {
    const access = await makeAccess('net', '12345678')
    const { mac, key } = readApiKey(access['stage/api.key'])
    expect(mac).toBe(normalMac(text(access['access/wlan-mac'])))
    expect(unbase64(key)).toHaveLength(32)
  })

  test('a random source that gives zeros makes no key', async () => {
    await expect(makeAccess('net', '12345678', (length) => new Uint8Array(length))).rejects.toMatchObject({
      code: 'E_KEYS', message: 'The random source of this computer does not work.',
    })
  })

  test('the address is one local station in lower case', () => {
    for (let i = 0; i < 200; i++) {
      const mac = randomMac()
      expect(mac).toMatch(/^[0-9a-f]{2}(:[0-9a-f]{2}){5}\n$/)
      expect(parseInt(mac.slice(0, 2), 16) & 3).toBe(2)
      normalMac(mac.trimEnd())
    }
    for (const byte of [0x00, 0xff]) {
      expect(randomMac((length) => new Uint8Array(length).fill(byte))).toMatch(byte ? /^fe:ff/ : /^02:00/)
    }
  })
})

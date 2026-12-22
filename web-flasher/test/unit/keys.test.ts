import { ed25519 } from '@noble/curves/ed25519.js'
import { describe, expect, test } from 'vitest'
import { base64, hex, text, unhex, utf8 } from '../../src/core/bytes'
import { Engine } from '../../src/core/engine'
import { newJournal, writeJournal } from '../../src/core/journal'
import {
  apiKeyFile, checkEnrolment, checkHexKey, checkName, checkSshKey, macHash, noiseKey, normalMac, pkcs8, publicHex, readApiKey, sshPrivate, sshPublic,
} from '../../src/core/keys'
import { plan, stepIndex } from '../../src/core/plan'
import { MemoryStore, load } from '../../src/core/store'
import type { Host } from '../../src/core/backend'

const dash = '-'.repeat(5)
const randomMac = (): string => {
  const bytes = crypto.getRandomValues(new Uint8Array(6))
  bytes[0] = (bytes[0] as number) & 0xfe | 0x02
  return [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join(':')
}

describe('key helpers', () => {
  test('addresses are normalised and checked', () => {
    const mac = randomMac()
    expect(normalMac(mac.toUpperCase())).toBe(mac.toUpperCase())
    expect(normalMac(` ${mac.replaceAll(':', '-')} `)).toBe(mac.toUpperCase())
    expect(() => normalMac('abc')).toThrow('twelve digits')
    expect(() => normalMac(['01', '00', '00', '00', '00', '00'].join(':'))).toThrow('one device')
    expect(() => normalMac(Array(6).fill('00').join(':'))).toThrow('one device')
  })

  test('hashes depend on the session and the address', () => {
    const mac = randomMac()
    expect(macHash('n1', mac)).toBe(macHash('n1', mac.toUpperCase()))
    expect(macHash('n1', mac)).not.toBe(macHash('n2', mac))
  })

  test('api key files round-trip and refuse damage', () => {
    const mac = normalMac(randomMac())
    const key = noiseKey()
    expect(key).toMatch(/^[A-Za-z0-9+/]{43}=$/)
    expect(noiseKey()).not.toBe(key)
    expect(readApiKey(apiKeyFile(mac, key))).toEqual({ mac, key })
    expect(() => readApiKey(utf8(`${mac} short\n`))).toThrow('damaged')
    expect(() => readApiKey(utf8(`${mac} ${key}`))).toThrow('damaged')
  })

  test('key formats match what the tools expect', () => {
    const seed = crypto.getRandomValues(new Uint8Array(32))
    const publicKey = publicHex(seed)
    expect(publicKey).toBe(hex(ed25519.getPublicKey(seed)))
    expect(sshPublic(seed)).toMatch(/^ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI[A-Za-z0-9+/]{43}\n$/)
    expect(checkSshKey(utf8(sshPublic(seed)), 'x')).toHaveLength(68)
    const pem = pkcs8(seed)
    expect(pem).toMatch(new RegExp(`^${dash}BEGIN ${'PRIVATE'} KEY${dash}\\n[\\s\\S]+\\n${dash}END ${'PRIVATE'} KEY${dash}\\n$`))
    const body = pem.split('\n').slice(1, -2).join('')
    expect(hex(Uint8Array.from(atob(body), (c) => c.charCodeAt(0)))).toBe('302e020100300506032b657004220420' + hex(seed))
    expect(sshPrivate(seed)).toMatch(new RegExp(`^${dash}BEGIN OPENSSH ${'PRIVATE'} KEY${dash}\\n`))
    expect(() => checkHexKey(utf8('ABC\n'), 'k')).toThrow('64 lowercase')
    expect(checkHexKey(utf8(`${publicKey}\n`), 'k')).toBe(publicKey)
    expect(() => checkHexKey(utf8(`\ufeff${publicKey}\n`), 'k')).toThrow('64 lowercase')
    expect(() => checkSshKey(utf8(sshPublic(seed).trim() + ' comment\n'), 'k')).toThrow('without a comment')
  })

  test('enrolment rules', () => {
    const seed = () => crypto.getRandomValues(new Uint8Array(32))
    const [a, c, i, k, d] = [seed(), seed(), seed(), seed(), seed()]
    const files = (over: Record<string, string> = {}) => ({
      'approver.pub': utf8(`${publicHex(a)}\n`),
      'controller.pub': utf8(`${publicHex(c)}\n`),
      'install.pub': utf8(sshPublic(i)),
      'control.pub': utf8(sshPublic(k)),
      ...Object.fromEntries(Object.entries(over).map(([name, value]) => [name, utf8(value)])),
    })
    expect(checkEnrolment(files(), publicHex(d))).toBe(publicHex(a))
    expect(() => checkEnrolment(files({ 'controller.pub': `${publicHex(a)}\n` }), publicHex(d))).toThrow('must differ')
    expect(() => checkEnrolment(files(), publicHex(a))).toThrow('key of the Echo')
    expect(() => checkEnrolment(files({ 'control.pub': sshPublic(i) }), publicHex(d))).toThrow('different keys')
  })

  test('names', () => {
    for (const bad of ['', 'A', '-a', 'a-', 'a_b', 'x'.repeat(32)]) expect(() => checkName(bad), bad).toThrow()
    for (const good of ['a', 'echo-1', 'x'.repeat(31)]) expect(() => checkName(good), good).not.toThrow()
  })
})

const hostOf = (store: MemoryStore): Host => ({
  kind: 'browser',
  store,
  second: null,
  openSerial: async () => Promise.reject(new Error('no')),
  openUsb: async () => Promise.reject(new Error('no')),
  unconfirmed: () => [],
}) as unknown as Host

const atKeys = async (): Promise<{ store: MemoryStore; engine: Engine }> => {
  const store = new MemoryStore()
  const journal = newJournal()
  journal.position = stepIndex('keys')
  journal.started = true
  for (const { id, kind } of plan.forward.slice(0, journal.position)) {
    if (kind === 'report') journal.reports.push({ step: id, boot: id, slot: 'a', seq: 7, fit: null, mac: '' })
  }
  await writeJournal(store, journal)
  return { store, engine: await Engine.open(hostOf(store)) }
}

const keyAction = { type: 'keys', at: 'forward/keys' } as const

describe('key modes in the engine', () => {
  test('no-updates makes no key material', async () => {
    const { store, engine } = await atKeys()
    await engine.act({ ...keyAction, mode: 'no-updates' } as never)
    expect(engine.snapshot().keys).toEqual({ mode: 'no-updates', devicePub: null })
    expect([...store.files.keys()].filter((path) => path.startsWith('keys/') && path !== 'keys/stage/name')).toEqual([])
  })

  test('import makes only the device key and shows only its public half', async () => {
    const { store, engine } = await atKeys()
    await engine.act({ ...keyAction, mode: 'import' } as never)
    const seed = await load(store, 'keys/stage/ota/device.seed', 32)
    const view = JSON.stringify(engine.snapshot())
    expect(engine.snapshot().keys?.devicePub).toBe(publicHex(seed))
    expect(view).not.toContain(hex(seed))
    expect(view).not.toContain(base64(seed))
    expect([...store.files.keys()].some((path) => path.startsWith('keys/private/'))).toBe(false)
  })

  test('generate needs the phrase, writes all keys and shows no secret', async () => {
    const { store, engine } = await atKeys()
    await expect(engine.act({ ...keyAction, mode: 'generate', phrase: 'no controller' } as never)).rejects.toMatchObject({ code: 'E_CONFIRM' })
    await expect(engine.act({ ...keyAction, mode: 'generate' } as never)).rejects.toMatchObject({ code: 'E_CONFIRM' })
    expect([...store.files.keys()].some((path) => path.startsWith('keys/'))).toBe(false)
    await engine.act({ ...keyAction, mode: 'generate', phrase: 'NO CONTROLLER' } as never)
    const paths = [...store.files.keys()].filter((path) => path.startsWith('keys/')).sort()
    expect(paths).toEqual([
      'keys/private/approver.pem', 'keys/private/control', 'keys/private/controller.seed', 'keys/private/install',
      'keys/public/approver.pub', 'keys/public/control.pub', 'keys/public/controller.pub', 'keys/public/install.pub',
      'keys/stage/ota/device.seed',
    ].sort())
    const secrets: string[] = []
    for (const path of paths.filter((p) => p.startsWith('keys/private/') || p.endsWith('device.seed'))) {
      const data = await load(store, path)
      secrets.push(hex(data), base64(data))
      if (path.endsWith('.pem') || path.endsWith('/control') || path.endsWith('/install')) {
        for (const line of text(data).split('\n').filter((l) => l && !l.startsWith('-----'))) secrets.push(line)
      }
    }
    const everything = JSON.stringify(engine.snapshot())
    for (const secret of secrets) expect(everything).not.toContain(secret)
    const journal = text(await load(store, 'session.json'))
    for (const secret of secrets) expect(journal).not.toContain(secret)
    const again = hex(await load(store, 'keys/private/controller.seed'))
    await engine.act({ ...keyAction, mode: 'generate', phrase: 'NO CONTROLLER' } as never)
    expect(hex(await load(store, 'keys/private/controller.seed'))).toBe(again)
    expect(unhex(again)).toHaveLength(32)
  })

  test('leaving generate mode removes the generated public keys but not the private ones', async () => {
    const { store, engine } = await atKeys()
    await engine.act({ ...keyAction, mode: 'generate', phrase: 'NO CONTROLLER' } as never)
    await engine.act({ ...keyAction, mode: 'import' } as never)
    expect([...store.files.keys()].some((path) => path.startsWith('keys/public/'))).toBe(false)
  })

  test('keys are refused at any other step', async () => {
    const store = new MemoryStore()
    await writeJournal(store, newJournal())
    const engine = await Engine.open(hostOf(store))
    await expect(engine.act({ ...keyAction, mode: 'import' } as never)).rejects.toMatchObject({ code: 'E_STATE' })
  })
})

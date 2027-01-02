import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, rmdirSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { crc32 } from 'node:zlib'
import { afterAll, beforeAll, describe, expect, test } from 'vitest'

const device = fileURLToPath(new URL('../../testkit/device.py', import.meta.url))
const script = fileURLToPath(new URL('../../../tools/usb-flasher/opendot-flash.sh', import.meta.url))
const LEB = 258048
const SYSTEMS = ['system_b', 'boot_b', 'system_a', 'boot_a', 'cache']
const VOLUMES = [...SYSTEMS, 'uboot_a', 'uboot_b']
const made: string[] = []

const sha = (data: Uint8Array | string): string => createHash('sha256').update(data).digest('hex')

function folder(): string {
  const path = mkdtempSync(join(tmpdir(), 'opendot-factory-'))
  made.push(path)
  return path
}

const sim = (...args: string[]): { code: number; out: string } => {
  const run = spawnSync('python3', ['-B', device, ...args], { encoding: 'utf8' })
  return { code: run.status ?? -1, out: run.stdout + run.stderr }
}

function record(seq: number, active: number, flags: number, a: string, b: string): Buffer {
  const head = Buffer.alloc(64)
  head.writeUInt32LE(0x5242444f, 0)
  head.writeUInt16LE(1, 4)
  head.writeUInt16LE(64, 6)
  head.writeUInt32LE(seq, 8)
  head[12] = active
  head[13] = flags
  head[14] = 3
  Buffer.from(a, 'hex').copy(head, 24)
  Buffer.from(b, 'hex').copy(head, 32)
  head.writeUInt32LE(crc32(head.subarray(0, 60)), 60)
  const block = Buffer.alloc(LEB, 0xff)
  head.copy(block)
  return Buffer.concat([block, block])
}

class Unit {
  readonly base: string
  readonly work: string
  readonly real: boolean

  constructor(real: boolean, fault?: string) {
    const root = folder()
    this.base = join(root, 'device')
    this.work = join(root, 'work')
    this.real = real
    mkdirSync(this.work)
    const run = sim('factory', this.base, ...(real ? [fault ?? '-', script] : fault ? [fault] : []))
    if (run.code !== 0) throw new Error(run.out)
    this.files()
  }

  volume(name: string): Buffer {
    const path = join(this.base, 'vol', name)
    const mode = statSync(path).mode & 0o777
    chmodSync(path, 0o600)
    const data = readFileSync(path)
    chmodSync(path, mode)
    return data
  }

  path(name: string): string {
    return join(this.work, name)
  }

  write(name: string, data: Uint8Array | string): string {
    writeFileSync(this.path(name), data)
    return sha(data)
  }

  private files(): void {
    mkdirSync(this.path('factory'))
    mkdirSync(this.path('access'))
    mkdirSync(this.path('stage'))
    const names = VOLUMES.map((name) => {
      const data = this.volume(name)
      this.write(`factory/${name}.bin`, data)
      return `${sha(data)}  ${name}.bin\n`
    })
    const unit = sha(`${sha(`opendot-save ${sha(this.volume('idme_nand'))}`)}\n`)
    this.write('factory/SHA256SUMS', `${names.join('')}${unit}  unit\n`)
    const hex = '11'.repeat(32)
    this.write('access/wpa_supplicant.conf', `ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\nssid=${hex.slice(0, 8)}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=${hex}\n}\n`)
    this.write('access/authorized_keys', `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIB${'x'.repeat(42)}\n`)
    this.write('access/dropbear_ed25519_host_key', Buffer.concat([Buffer.from('0000000b7373682d6564323535313900000040', 'hex'), Buffer.alloc(64, 7)]))
    this.write('access/wlan-mac', '02:00:00:00:00:01\n')
    this.write('stage/api.key', 'key\n')
    this.write('stage/name', 'kitchen\n')
    const sums = readFileSync(join(this.base, 'package', 'SHA256SUMS'), 'utf8')
    const version = sums.split('  ')[1]!.split('/')[0]!
    for (const [from, to] of [['system-cannoli-base.sqfs', 'system'], ['cannoli-612.itb', 'boot']]) {
      copyFileSync(join(this.base, 'package', version, from!), this.path(to!))
    }
    for (const name of ['uboot_a.fit', 'uboot_b.fit']) copyFileSync(join(this.base, name), this.path(name))
    const system = readFileSync(this.path('system'))
    const used = Math.ceil(Number(system.readBigUInt64LE(40)) / 4096) * 4096
    const build = sha(system.subarray(0, used)).slice(0, 16)
    const none = '0'.repeat(16)
    this.write('record-b', record(1, 1, 2, none, build))
    this.write('record-both', record(2, 1, 3, build, build))
    this.write('zero.tar', Buffer.alloc(1024))
  }

  sum(name: string): string {
    return sha(readFileSync(this.path(name)))
  }

  unit(): string {
    return sha(this.volume('idme_nand'))
  }

  flash(...args: string[]): { code: number; out: string } {
    const root = join(this.base, 'root')
    const run = spawnSync('/bin/sh', [join(root, 'bin', 'opendot-flash'), ...args], {
      cwd: this.work,
      encoding: 'utf8',
      env: { ...process.env, PATH: join(root, 'bin'), OD1_HOST_PATH: process.env.PATH, OD1_ROOT: root, LC_ALL: 'C' },
    })
    return { code: run.status ?? -1, out: run.stdout + run.stderr }
  }

  state(): Record<string, string> {
    const out: Record<string, string> = {}
    for (const name of readdirSync(join(this.base, 'vol')).sort()) {
      out[name] = name.endsWith('.torn') ? 'torn' : sha(this.volume(name))
    }
    const user = join(this.base, 'userdata')
    for (const entry of readdirSync(user, { recursive: true, withFileTypes: true })) {
      const path = join(entry.parentPath, entry.name)
      out[`userdata/${path.slice(user.length + 1)}`] = entry.isFile() ? sha(readFileSync(path)) : 'dir'
    }
    out.rollback = existsSync(join(this.base, 'root/run/opendot-flash/rollback')) ? readFileSync(join(this.base, 'root/run/opendot-flash/rollback'), 'utf8') : ''
    return out
  }
}

afterAll(() => {
  for (const path of made) rmSync(path, { recursive: true, force: true })
})

const escape = (text: string): string => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')

function patterns(): RegExp[] {
  const source = readFileSync(script, 'utf8')
  const messages = [...source.matchAll(/\b(?:say|die|broken) "((?:\$\((?:[^()]|\([^()]*\))*\)|[^"\\]|\\.)*)"/g)].map((found) => found[1]!)
  const faults = [...source.matchAll(/print "([^"]+)"(?: wrong " )?/g)].map((found) => found[1]!)
  const usage = source.slice(source.indexOf("<< 'EOF'\n") + 9, source.indexOf('\nEOF\n')).split('\n')
  const hole = /\$\((?:[^()]|\([^()]*\))*\)|\$\{(?:[^{}]|\{[^{}]*\})*\}|\$[A-Za-z_]+|\$\d/g
  const shaped = messages
    .filter((message) => message.replace(hole, '').replace(/[^A-Za-z]/g, '').length >= 6)
    .map((message) => new RegExp(`^opendot-flash: (?:REFUSED: |FAILED: )?${message.split(hole).map(escape).join('.*')}(?:; .*)?$`))
  const awk = faults.map((message) => new RegExp(`${escape(message.trim())}`))
  return [...shaped, ...awk, ...usage.map((line) => new RegExp(`^${escape(line)}$`))]
}

describe('simulated factory unit against opendot-flash.sh', { timeout: 180000 }, () => {
  let ours: Unit
  let theirs: Unit
  const known = patterns()
  const spoken: string[] = []

  beforeAll(() => {
    ours = new Unit(false)
    theirs = new Unit(true)
  }, 60000)

  const both = (args: (unit: Unit) => string[], expected = 0, fault?: object): string => {
    const results = [ours, theirs].map((unit) => {
      if (fault) writeFileSync(join(unit.base, 'faults.json'), JSON.stringify(fault))
      return unit.flash(...args(unit))
    })
    const [mine, real] = results as [{ code: number; out: string }, { code: number; out: string }]
    if (fault && !('flip' in fault)) {
      expect(real.out.startsWith(mine.out), `${args(ours).join(' ')}\n${mine.out}\n${real.out}`).toBe(true)
      expect(real.out.slice(mine.out.length)).toMatch(/^(opendot-flash: FAILED: [^\n]*\n)?$/)
    } else {
      expect(mine.out, args(ours).join(' ')).toBe(real.out)
    }
    expect(mine.code, args(ours).join(' ')).toBe(real.code)
    expect(mine.code, mine.out).toBe(expected)
    expect(ours.state()).toEqual(theirs.state())
    spoken.push(...mine.out.split('\n').filter((line) => line !== ''))
    return mine.out
  }

  const word = (...args: string[]) => (): string[] => args
  const file = (command: string, volume: string, name: string) => (unit: Unit): string[] => [command, volume, name, unit.sum(name)]
  const factory = (volume: string) => (unit: Unit): string[] => ['rollback', volume, `factory/${volume}.bin`, unit.sum(`factory/${volume}.bin`)]
  const begin = (unit: Unit): string[] => ['rollback', 'factory', 'factory/SHA256SUMS', unit.sum('factory/SHA256SUMS')]
  const full = (volume: string) => (unit: Unit): string[] => ['verify', volume, String(unit.volume(volume).length), sha(unit.volume(volume))]
  const restart = (): void => {
    for (const unit of [ours, theirs]) sim('power', unit.base)
  }
  const open = (): void => {
    both((unit) => ['attach', unit.unit()])
  }

  test('the acceptance check', () => {
    both(word('status'), 1)
    both(word('attach', 'ab'), 1)
    both(word('attach', '0'.repeat(64)), 1)
    both(word('attach'))
    both(begin, 1)
    open()
    both(word('status'))
    for (const volume of VOLUMES) both(full(volume))
    both((unit) => ['verify', 'boot_a', '10', unit.unit()], 1)
    both(word('verify', 'boot_a', '010', 'a'.repeat(64)), 1)
    both(word('verify', 'nothing', '10', 'a'.repeat(64)), 1)
    both(word('rollback', 'system_b', 'system', 'a'.repeat(64)), 1)
    both((unit) => ['rollback', 'factory', 'factory/SHA256SUMS', unit.unit()], 1)
    both(begin)
    both(begin, 1)
    both(factory('boot_b'), 1)
    both(file('write', 'boot_b', 'boot'), 1)
    restart()
    open()
  })

  test('the check of userdata only reads', () => {
    const before = ours.state()
    both(word('access', 'check'))
    both(word('access', 'check', 'access'), 2)
    for (const name of ['techo5-linux.new', 'techo5-linux', 'opendot', 'opendot.before.tar.new', 'opendot.before.tar']) {
      for (const unit of [ours, theirs]) mkdirSync(join(unit.base, 'userdata', name))
      const held = ours.state()
      expect(both(word('access', 'check'), 1)).toContain(`REFUSED: userdata already holds ${name}`)
      expect(ours.state()).toEqual(held)
      for (const unit of [ours, theirs]) rmdirSync(join(unit.base, 'userdata', name))
    }
    expect(ours.state()).toEqual(before)
  })

  test('access, its refusals and its undo', () => {
    both(word('access', 'missing'), 1)
    both(word('access', 'stage'), 1)
    both(word('access', 'access/'))
    both(word('access', 'access'))
    both(word('access', 'check'), 1)
    both(word('access', 'undo', 'access'))
    both(word('access', 'undo', 'access'))
    both(word('access', 'check'))
    both(word('access', 'access'))
  })

  test('provision, a cut in it, and the first backup', () => {
    both(word('baseline', 'none.tar'), 1)
    both(word('provision', './stage', 'first.tar'), 1, { provision: 1 })
    open()
    both(word('provision', './stage', 'first.tar'))
    both(word('provision', './stage', 'first.tar'))
    both(word('baseline', 'again.tar'))
    both(word('access', 'undo', 'access'), 1)
    both(word('access', 'check'), 1)
  })

  test('both slots with the same build, cuts and refusals', () => {
    both(file('write', 'boot_a', 'boot'), 1)
    both(file('write', 'uboot_a', 'uboot_a.fit'), 1)
    both(file('write', 'system_b', 'system'), 1, { tear: { volume: 'system_b' } })
    open()
    both(file('write', 'system_b', 'system'))
    both(file('write', 'system_b', 'system'))
    both(file('write', 'boot_b', 'boot'), 1, { flip: 'boot_b' })
    both(file('write', 'boot_b', 'boot'))
    both(file('write', 'cache', 'record-b'), 1, { tear: { volume: 'cache' } })
    open()
    both((unit) => ['write-pair', 'uboot_a.fit', unit.sum('uboot_a.fit'), 'uboot_b.fit', unit.sum('uboot_b.fit')], 1)
    both(file('write', 'cache', 'record-b'))
    both(file('write', 'system_b', 'system'), 1)
    both(file('write', 'system_a', 'system'))
    both(file('write', 'boot_a', 'boot'))
    both(file('write', 'cache', 'record-b'), 1)
    both(file('write', 'cache', 'record-both'))
    const pair = (command: string) => (unit: Unit): string[] => [command, 'uboot_a.fit', unit.sum('uboot_a.fit'), 'uboot_b.fit', unit.sum('uboot_b.fit')]
    both(pair('write-pair'), 1, { tear: { volume: 'uboot_a' } })
    open()
    both(pair('write-pair'))
    both(pair('verify-pair'))
    both(word('detach'))
  })

  test('the way back from the factory save, with cuts', () => {
    open()
    both(begin)
    both(factory('system_b'), 1, { tear: { volume: 'system_b' } })
    open()
    both(factory('system_b'), 1)
    both(begin)
    both(factory('system_b'))
    both(factory('boot_b'), 1, { tear: { volume: 'boot_b' } })
    open()
    both(begin)
    for (const volume of ['system_b', 'boot_b', 'system_a', 'boot_a', 'cache', 'uboot_b', 'uboot_a']) both(factory(volume))
    both(word('rollback', 'userdata', 'zero.tar', 'a'.repeat(64)), 1)
    both((unit) => ['rollback', 'userdata', 'again.tar', unit.sum('again.tar')], 1, { restored: 1 })
    open()
    both(begin)
    for (const volume of ['system_b', 'boot_b', 'system_a', 'boot_a', 'cache', 'uboot_b', 'uboot_a']) both(factory(volume))
    both((unit) => ['rollback', 'userdata', 'again.tar', unit.sum('again.tar')])
    both(word('access', 'undo', 'access'))
    for (const volume of VOLUMES) both(full(volume))
    both(word('status'))
    for (const volume of VOLUMES) expect(sha(ours.volume(volume))).toBe(ours.sum(`factory/${volume}.bin`))
    expect(Object.keys(ours.state()).filter((name) => name.startsWith('userdata/')).sort()).toEqual(['userdata/data', 'userdata/data/factory.prop'])
  })

  test('every line the simulator printed is a message of the script', () => {
    expect(spoken.length).toBeGreaterThan(100)
    expect(spoken.filter((line) => !known.some((pattern) => pattern.test(line)))).toEqual([])
  })
})

describe('faults of a factory unit', { timeout: 180000 }, () => {
  test.each(['has-techo5', 'has-record', 'upd-marker'])('%s shows where the engine can see it', (fault) => {
    const unit = new Unit(false, fault)
    unit.flash('attach', unit.unit())
    const out = unit.flash('status').out
    if (fault === 'has-record') expect(out).toContain('cache: sequence 5')
    if (fault === 'upd-marker') expect(out).toContain('system_a upd_marker 1')
    if (fault === 'has-techo5') expect(unit.flash('access', 'access').out).toContain('already has a techo5-linux')
  })

  test.each(['access', 'access-undo'])('a power cut in %s leaves an unfinished folder that the next run clears', (fault) => {
    const unit = new Unit(false)
    unit.flash('attach', unit.unit())
    if (fault === 'access-undo') expect(unit.flash('access', 'access').code).toBe(0)
    writeFileSync(join(unit.base, 'faults.json'), JSON.stringify({ [fault]: 1 }))
    const args = fault === 'access-undo' ? ['access', 'undo', 'access'] : ['access', 'access']
    expect(unit.flash(...args).code).not.toBe(0)
    expect(existsSync(join(unit.base, 'userdata/techo5-linux.new'))).toBe(true)
    expect(unit.flash(...args).out).toContain('ubi0 is not attached')
    unit.flash('attach', unit.unit())
    expect(unit.flash(...args).code).toBe(0)
    expect(existsSync(join(unit.base, 'userdata/techo5-linux.new'))).toBe(false)
  })
})

describe('an installed unit', { timeout: 180000 }, () => {
  const nonce = '0123456789abcdef'

  function installed(): Unit {
    const unit = new Unit(false)
    const act = (...args: string[]): void => {
      const run = unit.flash(...args)
      if (run.code !== 0) throw new Error(run.out)
    }
    act('attach', unit.unit())
    act('access', 'access')
    for (const [volume, name] of [['system_b', 'system'], ['boot_b', 'boot'], ['cache', 'record-b'], ['system_a', 'system'], ['boot_a', 'boot'], ['cache', 'record-both']]) {
      act('write', volume!, name!, unit.sum(name!))
    }
    act('write-pair', 'uboot_a.fit', unit.sum('uboot_a.fit'), 'uboot_b.fit', unit.sum('uboot_b.fit'))
    act('detach')
    sim('power', unit.base)
    return unit
  }

  const field = (line: string, name: string): string => new RegExp(` ${name}=([^ ]+)`).exec(line)![1]!
  const text = (value: string): string => Buffer.from(value, 'hex').toString().replace(/\0$/, '')

  test('reports slot b, tries slot a once and comes back', () => {
    const unit = installed()
    const look = (): string => sim('boot', unit.base, nonce).out
    const first = look()
    expect(first).toMatch(/^OPENDOT-REPORT 1 /)
    expect([text(field(first, 'slot')), text(field(first, 'reason')), field(first, 'trial'), field(first, 'seq')]).toEqual(['b', 'normal', '00000000', '00000002'])
    expect(field(first, 'mac')).toBe(sha(`${nonce}02:00:00:00:00:01`))
    expect(field(look(), 'boot')).toBe(field(first, 'boot'))
    expect(sim('try-a', unit.base).code).toBe(0)
    const trial = look()
    expect([text(field(trial, 'slot')), text(field(trial, 'reason')), field(trial, 'trial')]).toEqual(['a', 'trial', '00000001'])
    const back = look()
    expect([text(field(back, 'slot')), field(back, 'trial')]).toEqual(['b', '00000000'])
    expect(new Set([first, trial, back].map((line) => field(line, 'boot'))).size).toBe(3)
  })

  test('does not start with both loaders broken, and not before an installation', () => {
    const unit = installed()
    for (const name of ['uboot_a', 'uboot_b']) writeFileSync(join(unit.base, 'vol', name), 'broken')
    sim('power', unit.base)
    expect(sim('boot', unit.base, nonce).out).toContain('DEAD no U-Boot')
    expect(sim('boot', new Unit(false).base, nonce).out).toContain('DEAD')
  })
})

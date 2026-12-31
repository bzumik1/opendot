import helper from '../shared/od1.sh?raw'
import { base64, concat, hex, random, sha, text, unbase64, utf8, view, type Bytes } from '../src/core/bytes'
import { macHash } from '../src/core/keys'
import type { Port } from '../src/core/od1'
import { FIT, SYSTEM } from '../src/core/package'
import { plan } from '../src/core/plan'
import { ROLES } from '../src/core/release'
import { knownSoft, SAYS, type Job, type KnownEcho } from './known-echo'
import { noise } from './archive'
import type { ReleaseKit } from './release-kit'
import type { Unit } from './web-world'

const DIR = '/run/od1/files/'
const ACCESS = ['wpa_supplicant.conf', 'authorized_keys', 'dropbear/dropbear_ed25519_host_key', 'wlan-mac']
const WATCHDOG = 'no deadman, the watchdog is fed until a reset'

const capacity = (name: string): number => (plan.volumes.find((volume) => volume.name === name)?.lebs as number) * plan.limits.leb

const system = (): Bytes => {
  const out = noise(8192, 41)
  out.set(utf8('hsqs'))
  view(out).setBigUint64(40, 8000n, true)
  return out
}

const fit = (): Bytes => {
  const out = noise(6000, 42)
  view(out).setUint32(0, 0xd00dfeed)
  view(out).setUint32(4, 5000)
  return out
}

const bootId = (): string => hex(random(16)).replace(/(.{8})(.{4})(.{4})(.{4})(.{12})/, '$1-$2-$3-$4-$5')

const word = (value: string): string => `${hex(utf8(value))}00`

const stamp = (slot: 'a' | 'b') => ({ slot, sequence: 7, label: '1.0.0', id: sha(utf8(slot)), ranges: [] })

export const softUnit = (echo: KnownEcho) => {
  const files = new Map<string, Bytes>(ROLES.map((role, at) => [role, noise(role.startsWith('uboot_') ? capacity(role) : 700 + at * 97, 100 + at)]))
  files.set(SYSTEM, system())
  files.set(FIT, fit())
  const { soft, state, restart } = knownSoft(echo)
  const commands: string[] = []
  const faults = {
    wrong: (job: Job, _args: string[]): Job => job,
    log: WATCHDOG,
    tool: plan.flashTools[0] as string,
    flags: null as string | null,
    reboot: (): void => void setTimeout(restarted, 5),
    noTrial: false,
    noReturn: false,
  }
  const running = { slot: 'b' as 'a' | 'b', trial: false, seen: false, asked: false, reason: 'normal' }
  let starts = 1
  let mac = ''
  let live: { listener: (data: Uint8Array) => void; lose: () => void } | null = null
  let receiving: { file: string; mark: string; offset: number; parts: string[] } | null = null

  const say = (line: string): void => live?.listener(utf8(`${line}\r\n`))

  const stored = (name: string): Bytes | undefined => state.files.get(`${DIR}${name}`)

  const restarted = (): void => {
    starts += 1
    const next = bootId()
    restart(next)
    receiving = null
    live?.lose()
    live = null
    Object.assign(running, { slot: running.asked ? 'a' : 'b', trial: running.asked, reason: running.asked ? 'trial' : 'normal', seen: false, asked: false })
  }

  const proven = (job: Job, args: string[]): Job => {
    const [command, first = ''] = args
    if (job.code !== 0) return job
    const lines = (list: string[]): Job => ({ code: 0, lines: list.map((line) => `${SAYS}${line}`) })
    if (command === 'access' && first !== 'undo') {
      mac = text(state.files.get(`${first}/wlan-mac`) as Bytes).trim()
      return lines([...ACCESS.map((path) => `VERIFIED userdata/techo5-linux/${path}`), 'VERIFIED the rest of userdata unchanged'])
    }
    if (command === 'provision') {
      state.files.set(args[2] as string, new Uint8Array(1024))
      return lines(['VERIFIED userdata/opendot/api.key', 'VERIFIED techo5-linux unchanged'])
    }
    if (command === 'baseline') state.files.set(first, new Uint8Array(1024))
    if (command === 'write') {
      const image = state.files.get(args[2] as string) as Bytes
      const full = concat(image, new Uint8Array(capacity(first) - image.length).fill(0xff))
      if (sha(image) !== args[3]) return { code: 1, lines: [`${SAYS}REFUSED: another file`] }
      state.volumes[first] = sha(full)
      return lines([`VERIFIED ${first} ${image.length} bytes ${args[3]}, upd_marker 0, corrupted 0`])
    }
    return job
  }

  state.wrong = (job, args) => {
    commands.push(args.join(' '))
    return faults.wrong(proven(job, args), args)
  }

  const known = soft.answer
  soft.answer = (command, given) => {
    const [name, file = '', from, length] = command.words
    if (name === 'hello') return known(command, given).map((line) => line.replace('flash=x', `flash=${plan.flashTools[0]}`))
    if (name === 'mtd' && faults.flags) return given.map((line) => line.replace('0x400', faults.flags as string))
    if (name === 'rm') {
      for (const path of state.files.keys()) if (path === `${DIR}${file}` || path.startsWith(`${DIR}${file}/`)) state.files.delete(path)
    }
    if (name === 'stat') {
      const data = stored(file)?.subarray(0, from === undefined ? undefined : Number(from))
      return [data ? `OK ${data.length} ${sha(data)}` : 'ERR E_NOFILE']
    }
    if (name === 'get' && stored(file)) {
      const data = (stored(file) as Bytes).subarray(Number(from), Number(from) + Number(length))
      return [`DATA ${data.length} ${sha(data)}`, ...(base64(data).match(/.{1,4096}/g) ?? []).map((line) => `:${line}`), 'OK']
    }
    if (name === 'put') return ['READY']
    if (name === 'reboot') faults.reboot()
    return known(command, given)
  }

  const shell = (line: string): boolean => {
    if (receiving) {
      if (line !== '.') receiving.parts.push(line.slice(1))
      else {
        const { file, mark, offset, parts } = receiving
        const data = unbase64(parts.join(''))
        receiving = null
        state.files.set(`${DIR}${file}`, concat((stored(file) ?? new Uint8Array(0)).subarray(0, offset), data))
        say(`OD1 ${mark} OK ${offset + data.length}`)
      }
      return true
    }
    const put = /od1\.sh ([0-9a-f]+) [0-9a-f]{8} put (\S+) (\d+) /.exec(line)
    if (put) receiving = { mark: put[1] as string, file: put[2] as string, offset: Number(put[3]), parts: [] }
    const mark = (kind: string): string | undefined => new RegExp(`${kind}''([0-9a-f]+)`).exec(line)?.[1]
    if (mark('OD1P')) say(`OD1P${mark('OD1P')}.${faults.tool}`)
    else if (mark('OD1S')) say(`OD1S${mark('OD1S')}.${sha(utf8(helper))}`)
    else if (mark('OD1W')) say(`OD1W${mark('OD1W')}.${line.includes(`'${faults.log}'`) ? 1 : 0}`)
    else if (mark('OD1C')) say(`OD1C${mark('OD1C')}.0`)
    else return false
    return true
  }

  const open = async (): Promise<Port> => {
    const mine = { listener: (_data: Uint8Array): void => {}, lose: (): void => {} }
    let gone = false
    live = mine
    soft.port.onData((data) => live === mine && mine.listener(data))
    return {
      send: async (data, ready) => {
        if (gone) throw new Error('closed')
        ready?.()
        const rest = text(data).split('\n').filter((line) => !queued(line))
        if (rest.some((line) => line !== '')) await soft.port.send(utf8(rest.join('\n')))
      },
      onData: (next) => {
        mine.listener = next
      },
      onLost: (next) => {
        mine.lose = () => {
          gone = true
          next()
        }
      },
      close: async () => {},
    }
  }

  const queued = (line: string): boolean => {
    if (!receiving && !/OD1[PSWC]''| put /.test(line)) return false
    if (/ put /.test(line)) {
      shell(line)
      return false
    }
    queueMicrotask(() => shell(line))
    return true
  }

  const installed = (): boolean => state.volumes.uboot_a === sha(files.get('uboot_a') as Bytes)

  const report = (nonce: string): string | null => {
    if (!installed()) return null
    if (running.trial && running.seen && !faults.noReturn) restarted()
    running.seen = true
    const image = files.get(FIT) as Bytes
    const number = (value: number): string => value.toString(16).padStart(8, '0')
    const body = `${nonce} slot=${word(running.slot)} reason=${word(running.reason)} trial=${number(Number(running.trial))} seq=${number(2)} fit=${sha(image.subarray(0, 5000))} uboot=${word(stamp('a').id)} boot=${state.boot} up=61 mac=${macHash(nonce, mac)}`
    return `OPENDOT-REPORT 1 ${body} sum=${sha(utf8(body)).slice(0, 8)}`
  }

  const unit = {
    rules: { ...echo.rules, flasherFits: [sha(files.get('flasher') as Bytes)] },
    tuning: { idle: 5000, poll: 1 },
    commands,
    kit: (): ReleaseKit => ({ files: new Map(files), stamps: { a: stamp('a'), b: stamp('b') } }),
    starts: (): number => starts,
    boot: () => state.boot,
    installed,
    restart: restarted,
    open,
    report,
    tryA: () => {
      if (faults.noTrial) return
      running.asked = true
      restarted()
    },
  } satisfies Unit

  return { ...unit, faults, state }
}

export type SoftUnit = ReturnType<typeof softUnit>

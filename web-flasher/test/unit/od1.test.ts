import helper from '../../shared/od1.sh?raw'
import { describe, expect, test } from 'vitest'
import { sha, utf8 } from '../../src/core/bytes'
import { Od1, type Port } from '../../src/core/od1'
import { plan } from '../../src/core/plan'
import { bytesSource, READ_LIMIT } from '../../src/core/store'

type Answer = (words: string[]) => string[] | undefined

const make = (options: { flash?: string; helperOk?: boolean; silent?: boolean; stat?: string; answer?: Answer; deliver?: (data: Uint8Array, give: (part: Uint8Array) => void) => void } = {}) => {
  const sent: string[] = []
  let mark = ''
  let listener: (data: Uint8Array) => void = () => {}
  let lost: () => void = () => {}
  const reply = (text: string): void => queueMicrotask(() => (options.deliver ?? ((data, give) => give(data)))(utf8(text + '\r\n'), listener))
  const say = (lines: string[]): void => reply(lines.map((line) => (line.startsWith(':') ? line.slice(1) : `OD1 ${mark} ${line}`)).join('\r\n'))
  const port: Port = {
    send: async (data) => {
      const text = new TextDecoder().decode(data)
      for (const line of text.split('\n')) {
        if (line === '' || line === '\u0003') continue
        sent.push(line)
        if (options.silent) continue
        if (line === '.') return say(options.answer?.(['.']) ?? [])
        let found = /echo OD1B''([0-9a-f]+)$/.exec(line)
        if (found) return reply(`OD1B${found[1]}`)
        found = /echo OD1S''([0-9a-f]+)\./.exec(line)
        if (found) return reply(`OD1S${found[1]}.${options.helperOk === false ? 'f'.repeat(64) : sha(utf8(helper))}`)
        found = /echo OD1C''([0-9a-f]+)\.\$\?$/.exec(line)
        if (found) return reply(`OD1C${found[1]}.0`)
        found = /od1\.sh ([0-9a-f]+) ([0-9a-f]{8}) (.*)$/.exec(line)
        if (found) {
          const words = (found[3] as string).split(' ')
          expect(sha(utf8(found[3] as string)).slice(0, 8)).toBe(found[2])
          mark = found[1] as string
          const scripted = options.answer?.(words)
          if (scripted) return say(scripted)
          if (words[0] === 'hello') return reply(`OD1 ${found[1]} OK boot=11111111-2222-3333-4444-555555555555 mem=100 flash=${options.flash ?? plan.flashTools[0]} attached=0 rolling=none job=none`)
          if (words[0] === 'stat') return reply(`OD1 ${found[1]} ${options.stat ?? 'ERR E_NOFILE missing'}`)
          return reply(`OD1 ${found[1]} OK`)
        }
      }
    },
    onData: (next) => {
      listener = next
    },
    onLost: (next) => {
      lost = next
    },
    close: async () => {},
  }
  return { port, sent, drop: () => lost() }
}

const talk = (answers: Record<string, string[][]>) => {
  const { port, sent } = make({
    answer: (words) => {
      const queue = answers[words[0] as string]
      return queue && (queue.length > 1 ? queue.shift() : queue[0])
    },
  })
  const asked = (command: string): number => sent.filter((line) => new RegExp(` [0-9a-f]{8} ${command}( |$)`).test(line)).length
  return { od1: new Od1(port, { idle: 200, poll: 1 }), asked }
}

const lines = (count: number, line: string): string[] => Array.from({ length: count }, () => line)
const EMPTY = sha(new Uint8Array())
const SIX = sha(utf8('ABCDEF'))
const MTD = ['MTD', '0', '100', '10', '1', '0', '0x400', 'ubi0']

describe('Od1 line protocol', () => {
  test('start syncs, checks the helper and reads hello', async () => {
    const { port, sent } = make()
    const hello = await new Od1(port, { idle: 500 }).start()
    expect(hello).toMatchObject({ boot: '11111111-2222-3333-4444-555555555555', attached: false, job: 'none', rolling: null })
    expect(sent.length).toBeGreaterThan(3)
    for (const line of sent) {
      expect(line.length).toBeLessThanOrEqual(512)
      expect(line.length).toBeLessThan(1024)
      expect(line).toMatch(/^[\x20-\x7e]*$/)
    }
  })

  test('a helper that does not arrive intact stops the start', async () => {
    const { port, sent } = make({ helperOk: false })
    await expect(new Od1(port, { idle: 500 }).start()).rejects.toMatchObject({ code: 'E_HASH' })
    const copies = sent.filter((line) => line.startsWith('printf %s'))
    expect(copies.length).toBeGreaterThan(0)
    for (const line of sent) expect(line.length).toBeLessThanOrEqual(512)
  })

  test('another flasher version is refused', async () => {
    await expect(new Od1(make({ flash: 'other' }).port, { idle: 500 }).start()).rejects.toMatchObject({ code: 'E_TOOL' })
  })

  test('an oversized command is refused before it is sent', async () => {
    const { port, sent } = make()
    const od1 = new Od1(port, { idle: 500 })
    await od1.sync()
    const before = sent.length
    await expect(od1.stat('x'.repeat(600))).rejects.toMatchObject({ code: 'E_LINE' })
    expect(sent.slice(before).some((line) => line.includes('xxxxxxxxxx'))).toBe(false)
    for (const line of sent) expect(line.length).toBeLessThanOrEqual(512)
  })

  test('arguments with unexpected characters are refused', async () => {
    const { port, sent } = make()
    const od1 = new Od1(port, { idle: 500 })
    await expect(od1.stat('a b; reboot')).rejects.toMatchObject({ code: 'E_ARGS' })
    expect(sent).toHaveLength(0)
  })

  test('a missing file is null and a silent Echo stops with a plain error', async () => {
    const { port } = make()
    expect(await new Od1(port, { idle: 500 }).stat('/tmp/none')).toBeNull()
    await expect(new Od1(make({ silent: true }).port, { idle: 50 }).sync()).rejects.toMatchObject({ code: 'E_SHELL' })
  }, 60000)

  test('a size that the device claims beyond the read limit is refused before anything is asked', async () => {
    const { port, sent } = make()
    const od1 = new Od1(port, { idle: 500 })
    for (const size of [READ_LIMIT + 1, 2 ** 40, 2 ** 63]) {
      await expect(od1.get('log', size, '0'.repeat(64))).rejects.toMatchObject({ code: 'E_SIZE' })
    }
    for (const size of [-1, 1.5, Number.NaN]) {
      await expect(od1.get('log', size, '0'.repeat(64))).rejects.toMatchObject({ code: 'E_HASH' })
    }
    expect(sent).toHaveLength(0)
  })

  test.each(['-4096', '4.5', '1e3', 'x', ''])('a file length "%s" from the device is refused before it is used', async (size) => {
    const { port, sent } = make({ stat: `OK ${size} ${sha(new Uint8Array())}` })
    const od1 = new Od1(port, { idle: 500 })
    const source = bytesSource(new Uint8Array(8192))
    await expect(od1.put('image', source)).rejects.toMatchObject({ code: 'E_HASH' })
    expect(sent.some((line) => / (put|rm) image/.test(line))).toBe(false)
  })

  test('a lost port fails with a lost link', async () => {
    const { port, drop } = make({ silent: true })
    const od1 = new Od1(port, { idle: 5000 })
    const waiting = od1.hello()
    setTimeout(drop, 20)
    await expect(waiting).rejects.toMatchObject({ name: 'LinkLost' })
  })
})

describe('Od1 answers of several lines', () => {
  test.each(['0x', '0x+1f', '0x12g4', '00001000', '-0x1000', '0x40000000000000', ''])('a damaged ECC offset "%s" is asked for again', async (offset) => {
    const good = ['ECC 0x00001000', 'ECC 0x00002000', 'OK 8 aa']
    const { od1, asked } = talk({ nand: [[`ECC ${offset}`, 'ECC 0x00002000', 'OK 8 aa'], good] })
    await expect(od1.nand(7, 0, 8192)).resolves.toEqual({ size: 8, sha256: 'aa', ecc: [4096, 8192] })
    expect(asked('nand')).toBe(2)
  })

  test('an ECC line that stays damaged stops the read', async () => {
    const { od1, asked } = talk({ nand: [['ECC 0xzz', 'OK 8 aa']] })
    await expect(od1.nand(7, 0, 8192)).rejects.toMatchObject({ code: 'E_HASH' })
    expect(asked('nand')).toBe(plan.limits.retries)
  })

  test('no more ECC lines than the range has pages', async () => {
    const answer = (count: number) => talk({ nand: [[...lines(count, 'ECC 0x00001000'), 'OK 8 aa']] }).od1.nand(7, 0, 2 * plan.limits.page)
    await expect(answer(2)).resolves.toMatchObject({ ecc: [4096, 4096] })
    await expect(answer(3)).rejects.toMatchObject({ code: 'E_HASH' })
  })

  test('every byte of an answer stays the character with its number', async () => {
    const name = String.fromCharCode(...Array.from({ length: 128 }, (_, i) => 128 + i))
    const { port } = make({
      answer: (words) => (words[0] === 'mtd' ? [`${MTD.slice(0, -1).join(' ')} ${name}`, 'OK'] : undefined),
      deliver: (data, give) => give(Uint8Array.from(new TextDecoder().decode(data), (char) => char.charCodeAt(0))),
    })
    expect((await new Od1(port, { idle: 200 }).mtds())[0]?.name).toBe(name)
  })

  test('no more than 64 MTD lines', async () => {
    const answer = (count: number) => talk({ mtd: [[...lines(count, MTD.join(' ')), 'OK']] }).od1.mtds()
    await expect(answer(64)).resolves.toHaveLength(64)
    await expect(answer(65)).rejects.toMatchObject({ code: 'E_HASH' })
  })

  test('no more than 64 LOG lines before the state', async () => {
    const answer = (count: number) => talk({ poll: [[...lines(count, 'LOG busy'), 'OK none - 0']] }).od1.drain()
    await expect(answer(64)).resolves.toBeNull()
    await expect(answer(65)).rejects.toMatchObject({ code: 'E_HASH' })
  })

  test.each(['OK', 'OK idle - 0'])('a job state outside of the protocol, "%s", is a damaged answer', async (bad) => {
    const answer = (count: number) => talk({ poll: [...Array.from({ length: count }, () => [bad]), ['OK none - 0']] })
    const once = answer(1)
    await expect(once.od1.drain()).resolves.toBeNull()
    expect(once.asked('poll')).toBe(2)
    const always = answer(plan.limits.retries)
    await expect(always.od1.drain()).rejects.toMatchObject({ code: 'E_HASH' })
    expect(always.asked('poll')).toBe(plan.limits.retries)
  })

  test('no more data lines than the asked bytes need', async () => {
    const whole = talk({ get: [[`DATA 6 ${SIX}`, ':QUJD', ':REVG', 'OK']] })
    await expect(whole.od1.get('f', 6, SIX)).resolves.toEqual(utf8('ABCDEF'))
    const endless = talk({ get: [[`DATA 6 ${SIX}`, ...lines(1000, ':QUJD')]] })
    await expect(endless.od1.get('f', 6, SIX)).rejects.toMatchObject({ code: 'E_HASH' })
  })

  test('a line end that is split between two reads adds no line to a data block', async () => {
    const { port, sent } = make({
      answer: (words) => (words[0] === 'get' ? [`DATA 6 ${SIX}`, ':QUJD', ':REVG', 'OK'] : undefined),
      deliver: (data, give) => {
        let from = 0
        for (let at = 1; at <= data.length; at++) {
          if (at < data.length && data[at] !== 10) continue
          give(data.subarray(from, at))
          from = at
        }
      },
    })
    await expect(new Od1(port, { idle: 200, poll: 1 }).get('f', 6, SIX)).resolves.toEqual(utf8('ABCDEF'))
    expect(sent.filter((line) => / get f /.test(line))).toHaveLength(1)
  })

  test.each([
    ['before', 1],
    ['inside', 2],
    ['at the end of', 3],
  ])('a line end that is split between two reads %s a data block does no harm', async (_, ends) => {
    const { port, sent } = make({
      answer: (words) => (words[0] === 'get' ? [`DATA 6 ${SIX}`, ':QUJD', ':REVG', 'OK'] : undefined),
      deliver: (data, give) => {
        const found = Array.from(data.keys()).filter((at) => data[at] === 10)
        const at = found.length > ends ? (found[ends - 1] as number) : data.length
        give(data.subarray(0, at))
        if (at < data.length) give(data.subarray(at))
      },
    })
    await expect(new Od1(port, { idle: 200, poll: 1 }).get('f', 6, SIX)).resolves.toEqual(utf8('ABCDEF'))
    expect(sent.filter((line) => / get f /.test(line))).toHaveLength(1)
  })
})

const flood = (echoNoise: string[], commandNoise: string[] = []) => {
  let listener: (data: Uint8Array) => void = () => {}
  const asked = { echo: 0, command: 0 }
  const feed = (chunks: string[]): void => {
    for (const chunk of chunks) setTimeout(() => listener(utf8(chunk)))
  }
  const port: Port = {
    send: async (data) => {
      const text = new TextDecoder().decode(data)
      const echo = /echo OD1B''([0-9a-f]+)/.exec(text)?.[1]
      const command = /od1\.sh ([0-9a-f]+) /.exec(text)?.[1]
      if (echo) {
        asked.echo++
        feed([...echoNoise, `\r\nOD1B${echo}\r\n`])
      }
      if (command) {
        asked.command++
        feed([...commandNoise, `\r\nOD1 ${command} OK\r\n`])
      }
    },
    onData: (next) => {
      listener = next
    },
    onLost: () => {},
    close: async () => {},
  }
  return { od1: new Od1(port), asked }
}

const noiseLines = (count: number): string[] =>
  Array.from({ length: Math.ceil(count / 1024) }, (_, i) => 'noise\r\n'.repeat(Math.min(1024, count - i * 1024)))

const noiseBytes = (count: number): string[] =>
  Array.from({ length: Math.ceil(count / 16384) }, (_, i) => 'x'.repeat(Math.min(16384, count - i * 16384)))

describe('Od1 waits that only get noise', () => {
  test.each([
    ['lines without the answer', noiseLines(65536), noiseLines(65537)],
    ['bytes without an end of line', noiseBytes(1048576), noiseBytes(1048577)],
  ])('%s end the wait', async (_, most, over) => {
    const near = flood(most)
    await near.od1.sync()
    expect(near.asked.echo).toBe(1)
    const past = flood(over)
    await expect(past.od1.sync()).rejects.toMatchObject({ code: 'E_SHELL' })
    expect(past.asked.echo).toBe(plan.limits.retries + 1)
  }, 60000)

  test('a command that only gets noise is asked a bounded number of times', async () => {
    const noise = noiseLines(65537)
    const shell = flood([], noise)
    await expect(shell.od1.remove('f')).rejects.toMatchObject({ code: 'E_TIMEOUT' })
    expect(shell.asked.command).toBe(plan.limits.retries)
    const none = flood(noise, noise)
    await expect(none.od1.remove('f')).rejects.toMatchObject({ code: 'E_SHELL' })
    expect(none.asked).toEqual({ command: 1, echo: plan.limits.retries + 1 })
  }, 60000)
})

describe('Od1 numbers from the device', () => {
  test.each([[1, ''], [2, '0x100'], [3, '1e1'], [4, ''], [5, '-1']])('a damaged number in word %i of an MTD line, "%s", is refused', async (at, word) => {
    const { od1 } = talk({ mtd: [[MTD.map((good, i) => (i === at ? word : good)).join(' '), 'OK']] })
    await expect(od1.mtds()).rejects.toMatchObject({ code: 'E_HASH' })
  })

  test.each(['', '0x8', '8e0', '-8', '100000000000000000000'])('a damaged size "%s" of a NAND read is asked for again', async (size) => {
    const { od1 } = talk({ nand: [[`OK ${size} aa`], ['OK 8 aa']] })
    await expect(od1.nand(7, 0, 8192)).resolves.toMatchObject({ size: 8 })
  })

  test.each(['', '0x8', '8e0', '-8', '100000000000000000000'])('a damaged size "%s" of the saved settings is asked for again', async (size) => {
    const { od1 } = talk({ presave: [[`OK ${size} aa 1 -`], ['OK 8 aa 1 -']] })
    await expect(od1.presave()).resolves.toMatchObject({ size: 8 })
  })

  test.each([['', null], ['0x0', null], ['0.0', null], ['4294967296', null], ['0', 0], ['1', 1]])('the exit code "%s" reads as %s', async (word, code) => {
    const { od1 } = talk({ poll: [[`OK done ${word} 0`]], log: [[`OK 0 ${EMPTY}`]] })
    await expect(od1.drain()).resolves.toEqual({ code, lines: [] })
  })

  test('a damaged size of the job log is refused', async () => {
    const { od1 } = talk({ poll: [['OK done 0 0']], log: [[`OK 0x0 ${EMPTY}`]] })
    await expect(od1.drain()).rejects.toMatchObject({ code: 'E_HASH' })
  })

  test('a damaged size of the restart helper is refused', async () => {
    const { od1 } = talk({ helper: [[`OK 0x0 ${EMPTY}`]] })
    await expect(od1.helper()).rejects.toMatchObject({ code: 'E_HASH' })
  })

  test('a damaged size after a data block sends the block again', async () => {
    const { od1, asked } = talk({
      stat: [['ERR E_NOFILE f'], [`OK 6 ${SIX}`]],
      put: [['READY'], ['ERR E_OFFSET have 6']],
      '.': [['OK 0x6']],
    })
    await expect(od1.put('f', bytesSource(utf8('ABCDEF')))).resolves.toBe(SIX)
    expect(asked('put')).toBe(2)
  })

  test('a damaged size in a refusal of a data block does not pass for the end of it', async () => {
    const { od1 } = talk({ stat: [['ERR E_NOFILE f'], [`OK 6 ${SIX}`]], put: [['ERR E_OFFSET have 0x6']] })
    await expect(od1.put('f', bytesSource(utf8('ABCDEF')))).rejects.toMatchObject({ code: 'E_OFFSET' })
  })
})

describe('Od1 sizes and fields from the device', () => {
  const LARGE = [`OK ${READ_LIMIT + 1} aa`]

  test('a job log that is too large to save is not asked for again', async () => {
    const { od1, asked } = talk({ poll: [['OK done 0 0']], log: [LARGE] })
    await expect(od1.drain()).rejects.toMatchObject({ code: 'E_SIZE' })
    expect([asked('log'), asked('get')]).toEqual([1, 0])
  })

  test('a restart helper that is too large to save is not asked for again', async () => {
    const { od1, asked } = talk({ helper: [LARGE] })
    await expect(od1.helper()).rejects.toMatchObject({ code: 'E_SIZE' })
    expect([asked('helper'), asked('get')]).toEqual([1, 0])
  })

  test('a damaged size of the job log is asked for again', async () => {
    const { od1, asked } = talk({ poll: [['OK done 0 0']], log: [['OK 0x0 aa'], [`OK 0 ${EMPTY}`]] })
    await expect(od1.drain()).resolves.toEqual({ code: 0, lines: [] })
    expect(asked('log')).toBe(2)
  })

  test('a damaged size of the restart helper is asked for again', async () => {
    const { od1, asked } = talk({ helper: [['OK 0x0 aa'], [`OK 0 ${EMPTY}`]] })
    await expect(od1.helper()).resolves.toHaveLength(0)
    expect(asked('helper')).toBe(2)
  })

  test.each([['100', 100], ['', 0], ['x', 0], ['1e3', 0], ['-1', 0], ['100000000000000000000', 0]])('the memory "%s" reads as %s', async (word, memory) => {
    const { od1 } = talk({ hello: [[`OK boot=11111111-2222-3333-4444-555555555555 mem=${word} flash=f attached=0 rolling=none job=none`]] })
    await expect(od1.hello()).resolves.toMatchObject({ memory })
  })

  test('a file length that is no number of the device is asked for again', async () => {
    const { od1, asked } = talk({ stat: [['OK 100000000000000000000 aa'], ['OK 6 aa']] })
    await expect(od1.stat('f')).resolves.toEqual({ size: 6, sha256: 'aa' })
    expect(asked('stat')).toBe(2)
  })

  test('an MTD index that does not fit is a damaged answer', async () => {
    const answer = (index: string) => talk({ mtd: [[MTD.map((good, i) => (i === 1 ? index : good)).join(' '), 'OK']] }).od1.mtds()
    await expect(answer('4294967295')).resolves.toMatchObject([{ index: 4294967295 }])
    await expect(answer('4294967296')).rejects.toMatchObject({ code: 'E_HASH' })
  })
})

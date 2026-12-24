import helper from '../../shared/od1.sh?raw'
import { describe, expect, test } from 'vitest'
import { sha, utf8 } from '../../src/core/bytes'
import { Od1, type Port } from '../../src/core/od1'
import { plan } from '../../src/core/plan'
import { bytesSource, READ_LIMIT } from '../../src/core/store'

const make = (options: { flash?: string; helperOk?: boolean; silent?: boolean; stat?: string } = {}) => {
  const sent: string[] = []
  let listener: (data: Uint8Array) => void = () => {}
  let lost: () => void = () => {}
  const reply = (text: string): void => queueMicrotask(() => listener(utf8(text + '\r\n')))
  const port: Port = {
    send: async (data) => {
      const text = new TextDecoder().decode(data)
      for (const line of text.split('\n')) {
        if (line === '' || line === '\u0003') continue
        sent.push(line)
        if (options.silent) continue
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
    for (const size of [READ_LIMIT + 1, 2 ** 40, 2 ** 64, -1, 1.5, Number.NaN]) {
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

import { describe, expect, test } from 'vitest'
import { RamImage, send, type Started } from '../../src/core/bl2usb'
import { concat, sha, utf8, type Bytes } from '../../src/core/bytes'
import type { Port } from '../../src/core/od1'
import { LinkLost, Stop } from '../../src/core/stop'
import { fakeClock } from '../../testkit/fake-clock'
import { fit, ramImage } from '../../testkit/web-release'

type Fault = { kind: 'silent' | 'unplugged' | 'broken' | 'wrong'; at: number } | null

interface Step {
  take: number[]
  answer: number[]
}

const word = (value: number): number[] => [(value >>> 24) & 0xff, (value >>> 16) & 0xff, (value >>> 8) & 0xff, value & 0xff]

const xor = (data: Uint8Array): number[] => {
  let [low, high] = [0, 0]
  for (let at = 0; at < data.length; at += 2) {
    low ^= data[at] as number
    high ^= data[at + 1] ?? 0
  }
  return [high, low]
}

const script = (data: Uint8Array): Step[] => {
  const step = (take: number[], answer: number[]): Step => ({ take, answer })
  const steps = [step([0xa0], [0x5f]), step([0x0a], [0xf5]), step([0x50], [0xaf]), step([0x05], [0xfa]), step([0xd7], [0xd7])]
  for (const value of [0x00200000, data.length, 0]) steps.push(step(word(value), word(value)))
  steps.at(-1)!.answer.push(0, 0)
  const chunks: Step[] = []
  for (let at = 0; at < data.length; at += 8192) chunks.push(step([...data.subarray(at, at + 8192)], []))
  chunks.at(-1)!.answer = [...xor(data), 0, 0]
  steps.push(...chunks, step([0xd5], [0xd5]), step([0xff, 0xff, 0xff, 0xff], [0xff, 0xff, 0xff, 0xff, 0, 0]))
  return steps
}

class Loader implements Port {
  steps: Step[]
  at = 0
  deaf = 0
  dead = false
  refused = false
  private data: (bytes: Uint8Array) => void = () => {}
  private lost: () => void = () => {}
  private readonly fault: Fault

  constructor(data: Uint8Array, fault: Fault = null) {
    this.steps = script(data)
    this.fault = fault
  }

  push(bytes: number[]): void {
    this.data(Uint8Array.from(bytes))
  }

  private hit(kind: NonNullable<Fault>['kind']): boolean {
    return this.fault?.kind === kind && this.fault.at === this.at
  }

  async send(bytes: Uint8Array): Promise<void> {
    expect(this.dead, 'written after the link was lost').toBe(false)
    if (this.refused) {
      expect([...bytes], 'written after a refusal').toEqual([0xa0])
      return
    }
    if (this.hit('broken')) {
      this.dead = true
      throw new Error('broken pipe')
    }
    if (this.deaf > 0) {
      expect([...bytes]).toEqual([0xa0])
      this.deaf -= 1
      return
    }
    const step = this.steps[this.at]
    expect(step, 'written after the end').toBeDefined()
    expect([...bytes], `step ${this.at}`).toEqual(step!.take)
    if (this.hit('silent')) this.refused = true
    else if (this.hit('wrong')) {
      const answer = step!.answer.slice()
      if (answer.length > 0) answer[answer.length - 1]! ^= 0x11
      this.push(answer)
      this.refused = true
    } else if (this.hit('unplugged')) {
      this.dead = true
      this.lost()
    } else this.push(step!.answer)
    this.at += 1
  }

  onData(listener: (bytes: Uint8Array) => void): void {
    this.data = listener
  }

  onLost(listener: () => void): void {
    this.lost = listener
  }

  async close(): Promise<void> {}
}

const data = ramImage()
const image = (bytes: Bytes): RamImage => RamImage.of(bytes, sha(bytes))
const chunks = Math.ceil(data.length / 8192)
const lastChunk = 8 + chunks - 1
const stages = [1, 2, 3, 4, 5, 6, 7, lastChunk, lastChunk + 1, lastChunk + 2]
const statuses = [7, lastChunk, lastChunk + 2] as const

const run = async (port: Loader | Port, told: [number, number][] = []): Promise<{ result: Promise<Started>; elapsed: number }> => {
  const clock = fakeClock()
  const sent = send(port, image(data), (done, total) => told.push([done, total]), clock)
  const result = clock.finish(sent)
  await result.catch(() => {})
  return { result, elapsed: clock.now() }
}

const refusal = async (port: Loader): Promise<Stop> => {
  const { result, elapsed } = await run(port)
  expect(elapsed).toBeLessThan(8000)
  const error = await result.then(
    () => null,
    (stop: unknown) => stop,
  )
  expect(error).toBeInstanceOf(Stop)
  return error as Stop
}

describe('sending the small image', () => {
  test('an odd image is sent byte for byte', async () => {
    const port = new Loader(data)
    const told: [number, number][] = []
    await expect((await run(port, told)).result).resolves.toBe('confirmed')
    expect(port.at).toBe(port.steps.length)
    expect(told).toEqual([[8192, data.length], [16384, data.length], [24576, data.length], [data.length, data.length]])
  })

  test('garbage before the answer is skipped', async () => {
    const port = new Loader(data)
    const registered = port.onData.bind(port)
    port.onData = (listener) => {
      registered(listener)
      listener(utf8('READY\0\0'))
    }
    await expect((await run(port)).result).resolves.toBe('confirmed')
  })

  test('a late window is greeted again', async () => {
    const port = new Loader(data)
    port.deaf = 2
    await expect((await run(port)).result).resolves.toBe('confirmed')
  })

  test('an endless stream of garbage is cut off', async () => {
    let listener: (bytes: Uint8Array) => void = () => {}
    const noise: Port = {
      send: async (bytes) => {
        expect([...bytes]).toEqual([0xa0])
        listener(new Uint8Array(10000).fill(0x55))
      },
      onData: (given) => {
        listener = given
      },
      onLost: () => {},
      close: async () => {},
    }
    await expect((await run(noise)).result).rejects.toMatchObject({ code: 'E_BL2' })
  })

  test('no answer to the greeting', async () => {
    const stop = await refusal(new Loader(data, { kind: 'silent', at: 0 }))
    expect(stop.code).toBe('E_BL2')
    expect(stop.message).toContain('before it answered')
  })

  test('a lost answer after the order to start is an unknown start', async () => {
    const last = statuses[2]
    for (const kind of ['silent', 'unplugged'] as const) {
      await expect((await run(new Loader(data, { kind, at: last }))).result).resolves.toBe('unknown')
    }
    const port = new Loader(data)
    port.steps[last]!.answer.length = 4
    await expect((await run(port)).result).resolves.toBe('unknown')
  })

  test.each(stages)('a byte that does not belong in the reply of step %i stops', async (at) => {
    const port = new Loader(data)
    port.steps[at]!.answer.unshift(0x77)
    expect((await refusal(port)).code).toBe('E_BL2')
    expect(port.at).toBe(at + 1)
  })

  test.each(stages.filter((at) => at !== statuses[2]))('silence at step %i ends', async (at) => {
    const port = new Loader(data, { kind: 'silent', at })
    expect((await refusal(port)).code).toBe('E_BL2')
    expect(port.at).toBe(at + 1)
  })

  test.each(stages.filter((at) => !statuses.includes(at as 7)))('a wrong echo at step %i stops', async (at) => {
    const port = new Loader(data, { kind: 'wrong', at })
    expect((await refusal(port)).code).toBe('E_BL2')
    expect(port.at).toBe(at + 1)
  })

  test.each([
    [statuses[0], 'before it was sent'],
    [statuses[1], 'after it was sent'],
    [statuses[2], 'order to start'],
  ])('a status that is not zero at step %i stops', async (at, words) => {
    const port = new Loader(data, { kind: 'wrong', at })
    const stop = await refusal(port)
    expect(stop.message).toContain(words)
    expect(port.at).toBe(at + 1)
  })

  test('a wrong checksum stops', async () => {
    const port = new Loader(data)
    const step = port.steps[lastChunk]!
    step.answer[1]! ^= 1
    step.answer.length = 2
    expect((await refusal(port)).message).toContain('undamaged')
    expect(port.at).toBe(lastChunk + 1)
  })

  test('a lost link is told as such', async () => {
    for (const at of [0, ...stages]) {
      for (const kind of ['unplugged', 'broken'] as const) {
        if (kind === 'unplugged' && at === statuses[2]) continue
        const port = new Loader(data, { kind, at })
        expect(await refusal(port), `${kind} ${at}`).toBeInstanceOf(LinkLost)
        expect(port.dead).toBe(true)
      }
    }
    for (let at = 8; at < 8 + chunks; at++) expect(await refusal(new Loader(data, { kind: 'broken', at }))).toBeInstanceOf(LinkLost)
  })

  test.each([0, 1, 7, 8, lastChunk, lastChunk + 1, lastChunk + 2])('a write at step %i that never ends is given up', async (at) => {
    const port = new Loader(data)
    const send = port.send.bind(port)
    port.send = (bytes) => (port.at === at ? new Promise(() => {}) : send(bytes))
    const stop = await refusal(port)
    expect(stop.code).toBe('E_BL2')
    expect(stop.message).toContain('stopped taking data')
    expect(port.at).toBe(at)
  })

  test('a lost link ends a write that hangs', async () => {
    const port = new Loader(data)
    let lost = (): void => {}
    port.onLost = (listener) => (lost = listener)
    port.send = () => {
      lost()
      return new Promise(() => {})
    }
    const { result, elapsed } = await run(port)
    await expect(result).rejects.toBeInstanceOf(LinkLost)
    expect(elapsed).toBe(0)
  })

  test('the checked bytes cannot be changed afterwards', async () => {
    const given = data.slice()
    const checked = image(given)
    given.fill(0)
    checked.copy().fill(0)
    const port = new Loader(data)
    const clock = fakeClock()
    const sent = send(port, checked, () => checked.copy().fill(0), clock)
    await expect(clock.finish(sent)).resolves.toBe('confirmed')
    expect(port.at).toBe(port.steps.length)
  })

  test('images that are refused', () => {
    const refused = (make: () => RamImage, words: string): void => {
      expect(make, words).toThrow(words)
      expect(make).toThrow(expect.objectContaining({ code: 'E_BL2' }))
    }
    const good = fit([2])
    expect(() => image(good)).not.toThrow()
    refused(() => RamImage.of(good, sha(utf8('other'))), 'SHA-256')
    const magic = good.slice()
    magic[0] = 0
    refused(() => image(magic), 'not a FIT')
    for (const versions of [[1], [3], [], [2, 3], [1, 2]]) refused(() => image(fit(versions)), 'anti-rollback version 2')
    refused(() => image(good.subarray(0, good.length - 1) as Bytes), 'damaged')
    refused(() => image(new Uint8Array(0)), '2 MiB')
    const large = concat(good, new Uint8Array(2 * 1024 * 1024 - good.length))
    expect(() => image(large)).not.toThrow()
    refused(() => image(concat(large, Uint8Array.of(0))), '2 MiB')
  })
})

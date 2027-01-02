import { describe, expect, it } from 'vitest'
import { sha, utf8, type Bytes } from '../../src/core/bytes'
import { framed, Ol1, storedTrial, unframed } from '../../src/core/ol1'
import { bytesSource } from '../../src/core/store'
import { noise } from '../../testkit/archive'
import { fakeClock } from '../../testkit/fake-clock'
import { GOOD_TRIAL, loaderModel, loaderPort, sameImage, type LoaderModel } from '../../testkit/soft-loader'

const image: Bytes = new Uint8Array(noise(20001, 77))
const allowed = [sha(image)]

const rig = (change: Partial<LoaderModel> = {}) => {
  const clock = fakeClock()
  const model = loaderModel(change)
  const port = loaderPort(model)
  const loader = new Ol1(port, clock)
  const code = (work: Promise<unknown>): Promise<string> =>
    clock.finish(work.then(() => 'passed', (error: { code?: string }) => error.code ?? String(error)))
  return { clock, model, port, loader, code }
}

const loaded = async (r: ReturnType<typeof rig>): Promise<void> => {
  await r.clock.finish(r.loader.hello())
  await r.clock.finish(r.loader.load(bytesSource(image), allowed))
}

const once = (match: string, change: (line: string) => string | null) => {
  let left = 1
  return (line: string): string | null => (line.includes(match) && left-- > 0 ? change(line) : line)
}

describe('a line', () => {
  it('has the CRC-32 of zlib over everything before the last space', () => {
    expect(framed('ol1 0011223344556677 1 HELLO')).toBe('ol1 0011223344556677 1 HELLO 32f70240\n')
    expect(unframed('ol1 0011223344556677 1 HELLO 32f70240')).toBe('ol1 0011223344556677 1 HELLO')
    expect(unframed('ol1 0011223344556677 1 HELL0 32f70240')).toBeNull()
    expect(unframed('')).toBeNull()
  })
})

describe('the greeting', () => {
  it('sends a zero byte and a line feed first, then says who answers', async () => {
    const r = rig()
    const sent: number[] = []
    const plain = r.port.send
    r.port.send = (data, ready) => {
      sent.push(...data)
      return plain(data, ready)
    }
    const hello = await r.clock.finish(r.loader.hello())
    expect(sent.slice(0, 2)).toEqual([0, 0x0a])
    expect(hello).toEqual({ boot: r.model.boot, build: 'web-loader-0', max: 16777216, line: 4096, state: 'empty', ready: null, nand: 'untouched', trial: null })
  })

  it('makes a half-written BOOT of an earlier page harmless', async () => {
    const r = rig()
    await loaded(r)
    const half = framed(`ol1 ${'a'.repeat(16)} 1 BOOT ${allowed[0]}`).slice(0, -1)
    await r.port.send(utf8(half))
    const next = new Ol1(r.port, r.clock)
    expect((await r.clock.finish(next.hello())).ready).toBe(allowed[0])
    expect(r.model.started).toBeNull()
  })

  it('is repeated while nobody answers, and ends after ten seconds', async () => {
    const r = rig({ reply: () => null })
    expect(await r.code(r.loader.hello())).toBe('E_TIMEOUT')
    expect(r.model.asked).toHaveLength(10)
    expect(r.clock.now()).toBe(10000)
  })

  it.each([
    ['another product', { product: 'other' }, 'E_DEVICE'],
    ['another program', { build: 'phase3-ram-linux' }, 'E_DEVICE'],
    ['another exception level', { level: '1' }, 'E_DEVICE'],
    ['a boot value that is not random text', { boot: 'x' }, 'E_LOADER'],
    ['lines that are too short', { line: 512 }, 'E_LOADER'],
  ])('refuses %s', async (_, change, wanted) => {
    const r = rig(change)
    expect(await r.code(r.loader.hello())).toBe(wanted)
  })

  it('counts no answer of another session or another request', async () => {
    const r = rig({ reply: (line) => framed((unframed(line.trimEnd()) as string).replace(/^OL1 [0-9a-f]{16}/, `OL1 ${'b'.repeat(16)}`)) })
    expect(await r.code(r.loader.hello())).toBe('E_TIMEOUT')
  })
})

describe('sending the installer system', () => {
  it('arrives whole and starts', async () => {
    const r = rig()
    const seen: number[] = []
    await r.clock.finish(r.loader.hello())
    const sum = await r.clock.finish(r.loader.load(bytesSource(image), allowed, (done) => void seen.push(done)))
    expect(sum).toBe(sha(image))
    expect(seen.at(-1)).toBe(image.length)
    expect(r.model.started).toBeNull()
    expect(await r.clock.finish(r.loader.boot(sum))).toBe('confirmed')
    expect(sameImage(r.model, image)).toBe(true)
  })

  it.each([1024, 1025, 4096, 16384, 65536])('keeps every line inside the %i bytes that the loader takes', async (line) => {
    const r = rig({ line })
    await loaded(r)
    expect(r.model.state).toBe('ready')
  })

  it.each(['OK 0', 'OK 3024', `OK ${sha(image)}`])('goes on when the answer "%s" is lost or damaged, and nothing is done twice', async (text) => {
    for (const change of [() => null, (line: string) => line.replace('OL1', 'OL2')]) {
      const r = rig({ reply: once(text, change) })
      await loaded(r)
      expect(r.model.state).toBe('ready')
      expect(sha(r.model.image as Bytes)).toBe(sha(image))
    }
  })

  it('sends nothing that is not on the list', async () => {
    const r = rig()
    await r.clock.finish(r.loader.hello())
    expect(await r.code(r.loader.load(bytesSource(image), ['0'.repeat(64)]))).toBe('E_PACKAGE')
    expect(r.model.asked).toEqual(['HELLO'])
  })

  it('refuses an image that is larger than the loader takes', async () => {
    const r = rig({ max: 20000 })
    await r.clock.finish(r.loader.hello())
    expect(await r.code(r.loader.load(bytesSource(image), allowed))).toBe('E_SIZE')
    expect(r.model.asked).toEqual(['HELLO'])
  })

  it('does not send an image again that is still ready', async () => {
    const r = rig()
    await loaded(r)
    const asked = r.model.asked.length
    const next = new Ol1(r.port, r.clock)
    await r.clock.finish(next.hello())
    await r.clock.finish(next.load(bytesSource(image), allowed))
    expect(r.model.asked.slice(asked)).toEqual(['HELLO'])
  })

  it('starts from zero after a cable that fell out in the middle', async () => {
    const r = rig({ before: (command, words) => command === 'DATA' && words[0] === '3024' && r.port.unplug() })
    await r.clock.finish(r.loader.hello())
    expect(await r.code(r.loader.load(bytesSource(image), allowed))).toBe('E_LINK')
    r.model.before = () => {}
    const next = new Ol1(loaderPort(r.model), r.clock)
    await r.clock.finish(next.hello())
    await r.clock.finish(next.load(bytesSource(image), allowed))
    expect(sha(r.model.image as Bytes)).toBe(sha(image))
  })
})

describe('the start', () => {
  it('is asked for only once when its answer is lost', async () => {
    const r = rig()
    await loaded(r)
    r.model.reply = () => null
    expect(await r.clock.finish(r.loader.boot(allowed[0] as string))).toBe('unknown')
    expect(r.model.asked.filter((line) => line.startsWith('BOOT'))).toHaveLength(1)
  })

  it('is not asked for when the check before sending refuses', async () => {
    const r = rig()
    await loaded(r)
    expect(await r.code(r.loader.boot(allowed[0] as string, () => {
      throw Object.assign(new Error('late'), { code: 'E_LATE' })
    }))).toBe('E_LATE')
    expect(r.model.asked.some((line) => line.startsWith('BOOT'))).toBe(false)
  })

  it('is refused for another image than the one that is ready', async () => {
    const r = rig()
    await loaded(r)
    expect(await r.code(r.loader.boot('1'.repeat(64)))).toBe('E_HASH')
    expect(r.model.started).toBeNull()
  })
})

describe('the trial', () => {
  it('passes for slot B from the expected note, and nothing starts after it', async () => {
    const r = rig()
    await loaded(r)
    await r.clock.finish(r.loader.trial(2))
    expect(await r.code(r.loader.boot(allowed[0] as string))).toBe('E_POWER')
    const next = new Ol1(r.port, r.clock)
    const hello = await r.clock.finish(next.hello())
    expect(hello.nand).toBe('read')
    expect(storedTrial(hello, 2)).toBe(true)
    expect(storedTrial(hello, 1)).toBe(false)
    expect(await r.code(next.load(bytesSource(image), allowed))).toBe('E_POWER')
    expect(await r.code(next.boot(allowed[0] as string))).toBe('E_POWER')
    expect(r.model.started).toBeNull()
  })

  it.each([
    GOOD_TRIAL.replace('slot=b', 'slot=a'),
    GOOD_TRIAL.replace('rec=2', 'rec=1'),
    GOOD_TRIAL.replace('fit=ok', 'fit=bad'),
    GOOD_TRIAL.replace('fc=0', 'fc=1'),
  ])('does not pass with %s', async (trial) => {
    const r = rig({ dryRun: () => trial })
    await r.clock.finish(r.loader.hello())
    expect(await r.code(r.loader.trial(2))).toBe('E_DRYRUN')
  })

  it('that failed asks for a power cut', async () => {
    const r = rig({ dryRun: () => null })
    await r.clock.finish(r.loader.hello())
    expect(await r.code(r.loader.trial(2))).toBe('E_POWER')
    const next = new Ol1(r.port, r.clock)
    expect(storedTrial(await r.clock.finish(next.hello()), 2)).toBe(false)
  })
})

import { describe, expect, test } from 'vitest'
import type { Port } from '../../src/core/od1'
import { contact, type Way } from '../../src/core/contact'
import { plan } from '../../src/core/plan'
import { offer } from '../../src/core/release'
import { LOADER, webSerial } from '../../src/host/web-serial'
import { bl2Loader } from '../../testkit/bl2-loader'
import { fakeClock } from '../../testkit/fake-clock'
import { mockSerial, type SerialModel } from '../../testkit/web-serial'
import { ramImage, release, TEST_KEY } from '../../testkit/web-release'

const found = offer({ ...plan, releaseKeys: [TEST_KEY] }, release())
if (found.kind !== 'ready') throw new Error('no test release')
const image = found.image

const rig = (browser: SerialModel['browser'], serialNumber = false) => {
  const clock = fakeClock()
  const echo = mockSerial({ browser, serialNumber, after: (ms, run) => void clock.after(ms, run), now: clock.now }, bl2Loader)
  const way: Way = browser === 'firefox' ? 'countin' : 'dialog'
  const hands = webSerial(echo.serial)
  const flow = contact(way, hands, image, clock)
  const phase = (): string => flow.view().phase
  const rest = async (): Promise<void> => {
    flow.unplugged()
    echo.unplug()
    await clock.advance(10000)
  }
  const start = async (): Promise<void> => {
    flow.begin()
    await rest()
  }
  const countIn = async (options: { click?: boolean; plugAt?: number } = {}): Promise<void> => {
    flow.count()
    const plugAt = options.plugAt ?? 3000
    clock.after(plugAt, () => echo.power())
    await clock.advance(3700)
    if (options.click !== false) flow.click()
    await clock.advance(4650)
  }
  return { clock, echo, hands, flow, phase, rest, start, countIn }
}

const sentBytes = (echo: ReturnType<typeof rig>['echo']): number[] => echo.images()[0]!

describe('first contact in Firefox', () => {
  test('one click, one permission, then the page greets by itself', async () => {
    const r = rig('firefox')
    await r.start()
    expect(r.phase()).toBe('ready')
    await r.countIn()
    expect(r.phase()).toBe('asking')
    expect(r.hands.permission()).toBe('asking')
    await r.clock.advance(7000)
    expect(r.echo.allow()).toBe(true)
    await r.clock.advance(100)
    expect(r.phase()).toBe('off')
    expect(r.hands.permission()).toBe('allowed')
    expect(r.echo.written()).toEqual([])
    await r.rest()
    expect(r.phase()).toBe('plug')
    r.echo.power()
    await r.clock.advance(5200)
    expect(r.phase()).toBe('sent')
    expect(r.hands.permission()).toBe('lasting')
    expect(r.flow.view().started).toBe('confirmed')
    expect(sentBytes(r.echo)).toEqual([...ramImage()])
    expect(r.echo.calls().requests).toBe(1)
  })

  test('the countdown shows 3, 2, 1, now and the button appears after it', async () => {
    const r = rig('firefox')
    await r.start()
    r.flow.count()
    const seen: number[] = []
    for (let i = 0; i < 4; i++) {
      seen.push(r.flow.view().beat)
      await r.clock.advance(1000)
    }
    expect(seen).toEqual([3, 2, 1, 0])
    expect(r.phase()).toBe('click')
  })

  test('the request is sent 5.35 s after now, not before', async () => {
    const r = rig('firefox')
    await r.start()
    r.flow.count()
    await r.clock.advance(3700)
    r.flow.click()
    await r.clock.advance(4649)
    expect(r.echo.calls().requests).toBe(0)
    await r.clock.advance(1)
    expect(r.echo.calls().requests).toBe(1)
  })

  test('no click in time is a calm miss and asks nothing', async () => {
    const r = rig('firefox')
    await r.start()
    await r.countIn({ click: false })
    expect(r.phase()).toBe('missed')
    expect(r.flow.view().miss).toBe('late')
    expect(r.echo.calls().requests).toBe(0)
    r.flow.again()
    expect(r.phase()).toBe('off')
  })

  test.each([
    ['a late plug', 3700],
    ['an early plug', 2000],
  ])('%s leaves the list without the Echo, and Block is a miss', async (_, plugAt) => {
    const r = rig('firefox')
    await r.start()
    await r.countIn({ plugAt })
    expect(r.echo.allow()).toBe(false)
    r.echo.block()
    await r.clock.advance(100)
    expect(r.phase()).toBe('missed')
    expect(r.flow.view().miss).toBe('blocked')
    expect(r.echo.written()).toEqual([])
    expect(r.hands.permission()).toBe('unknown')
  })

  test('five misses lead to help, and help leads on', async () => {
    const r = rig('firefox')
    await r.start()
    for (let miss = 1; miss <= 5; miss++) {
      await r.countIn({ click: false })
      expect(r.phase()).toBe(miss < 5 ? 'missed' : 'help')
      if (miss < 5) {
        r.flow.again()
        await r.rest()
      }
    }
    r.flow.again()
    expect(r.phase()).toBe('off')
    expect(r.flow.view().misses).toBe(0)
  })

  test('after the permission a miss needs no click again', async () => {
    const r = rig('firefox')
    await r.start()
    await r.countIn()
    await r.clock.advance(1000)
    r.echo.allow()
    await r.clock.advance(100)
    await r.rest()
    r.echo.power()
    await r.clock.advance(5200)
    expect(r.phase()).toBe('sent')
  })

  test('a port that another program holds is a miss that says so', async () => {
    const r = rig('firefox')
    await r.start()
    await r.countIn()
    await r.clock.advance(1000)
    r.echo.allow()
    await r.clock.advance(100)
    await r.rest()
    r.hands.open = async () => {
      throw new Error('held')
    }
    r.echo.plug()
    await r.clock.advance(100)
    expect(r.flow.view().miss).toBe('busy')
    expect(r.echo.written()).toEqual([])
  })

  test('another window of the Echo after the sending changes nothing', async () => {
    const r = rig('firefox')
    await r.start()
    await r.countIn()
    await r.clock.advance(1000)
    r.echo.allow()
    await r.clock.advance(100)
    await r.rest()
    r.echo.plug()
    r.echo.plug()
    await r.clock.advance(1000)
    const after = r.echo.written().length
    const opens = r.echo.calls().opens
    r.echo.plug()
    await r.clock.advance(1000)
    expect(r.echo.written().length).toBe(after)
    expect(r.echo.calls().opens).toBe(opens)
    expect(r.echo.images()).toHaveLength(1)
  })

  test('a permission given while the Echo is still there gets the image through at once', async () => {
    const r = rig('firefox')
    await r.start()
    await r.countIn()
    expect(r.echo.allow()).toBe(true)
    await r.clock.advance(200)
    expect(r.phase()).toBe('sent')
  })

  test('a tab closed in the middle of the sending stops the sending', async () => {
    const r = rig('firefox')
    await r.start()
    await r.countIn()
    await r.clock.advance(1000)
    r.echo.allow()
    await r.clock.advance(100)
    await r.rest()
    r.flow.subscribe(() => {
      if (r.flow.view().done > 0) r.flow.dispose()
    })
    r.echo.power()
    await r.clock.advance(20000)
    expect(r.echo.images()).toEqual([])
    expect(r.echo.written().length).toBeGreaterThan(8192)
    expect(r.echo.written().length).toBeLessThan(ramImage().length)
  })

  test('a closed tab sends nothing more and ignores what comes later', async () => {
    const r = rig('firefox')
    await r.start()
    await r.countIn()
    let changes = 0
    r.flow.subscribe(() => changes++)
    r.flow.dispose()
    r.echo.allow()
    await r.clock.advance(100)
    r.echo.plug()
    await r.clock.advance(1000)
    expect(changes).toBe(0)
    expect(r.echo.written()).toEqual([])
    expect(r.echo.calls().opens).toBe(0)
  })

  test('nothing is greeted before the person starts', async () => {
    const r = rig('chrome', true)
    r.flow.begin()
    await r.rest()
    r.flow.pick()
    r.echo.plug()
    r.echo.pick()
    await r.clock.advance(200)
    const later = contact('dialog', r.hands, image, r.clock)
    const written = r.echo.written().length
    r.echo.unplug()
    r.echo.plug()
    await r.clock.advance(1000)
    expect(later.view().phase).toBe('check')
    expect(r.echo.written().length).toBe(written)
  })
})

describe('first contact in Chrome', () => {
  const pick = async (r: ReturnType<typeof rig>, fast: boolean): Promise<void> => {
    await r.start()
    expect(r.phase()).toBe('pick')
    r.flow.pick()
    expect(r.phase()).toBe('asking')
    expect(r.echo.calls().requests).toBe(1)
    r.echo.power()
    await r.clock.advance(fast ? 5100 : 5700)
  }

  test('a person who is fast enough gets the image through at once', async () => {
    const r = rig('chrome')
    await pick(r, true)
    expect(r.echo.pick()).toBe(true)
    await r.clock.advance(200)
    expect(r.phase()).toBe('sent')
    expect(sentBytes(r.echo)).toEqual([...ramImage()])
  })

  test('a person who is too slow finds the line gone, cancels and tries again', async () => {
    const r = rig('chrome')
    await pick(r, false)
    expect(r.echo.pick()).toBe(false)
    r.echo.cancel()
    await r.clock.advance(100)
    expect(r.phase()).toBe('closed')
    r.flow.nothing()
    expect(r.phase()).toBe('missed')
    expect(r.flow.view().miss).toBe('gone')
    r.flow.again()
    await r.rest()
    expect(r.phase()).toBe('pick')
  })

  test('a window closed too early opens again and is no miss', async () => {
    const r = rig('chrome')
    await r.start()
    r.flow.pick()
    r.echo.power()
    await r.clock.advance(2000)
    r.echo.cancel()
    await r.clock.advance(100)
    expect(r.phase()).toBe('closed')
    r.flow.pick()
    expect(r.phase()).toBe('asking')
    await r.clock.advance(3000)
    expect(r.echo.pick()).toBe(true)
    await r.clock.advance(200)
    expect(r.phase()).toBe('sent')
    expect(r.flow.view().misses).toBe(0)
    expect(r.echo.calls().requests).toBe(2)
  })

  const granted = async (serialNumber: boolean): Promise<ReturnType<typeof rig>> => {
    const r = rig('chrome', serialNumber)
    await pick(r, true)
    r.hands.open = ((open) => {
      let first = true
      return async (port: SerialPort) => {
        if (first) {
          first = false
          throw new Error('gone')
        }
        return open(port)
      }
    })(r.hands.open)
    r.echo.pick()
    await r.clock.advance(100)
    expect(r.phase()).toBe('missed')
    expect(r.flow.view().miss).toBe('gone')
    r.flow.again()
    await r.rest()
    expect(r.phase()).toBe('pick')
    r.flow.pick()
    r.echo.power()
    await r.clock.advance(5200)
    return r
  }

  test('confirmed too late with a serial number: the next cycle needs no click in the window', async () => {
    const r = await granted(true)
    expect(r.phase()).toBe('sent')
    expect(r.hands.permission()).toBe('lasting')
    expect(r.flow.view().leftover).toBe(true)
    r.echo.cancel()
    await r.clock.advance(100)
    expect(r.phase()).toBe('sent')
    expect(r.flow.view().leftover).toBe(false)
  })

  test('confirmed too late without a serial number: the window is already open for the next try', async () => {
    const r = await granted(false)
    expect(r.phase()).toBe('asking')
    expect(r.echo.pick()).toBe(true)
    await r.clock.advance(200)
    expect(r.phase()).toBe('sent')
    expect(r.flow.view().leftover).toBe(false)
  })

  test('a lasting permission that once brought the Echo back stays a miss, not forgotten', async () => {
    const r = rig('firefox')
    await r.start()
    await r.countIn()
    await r.clock.advance(1000)
    r.echo.allow()
    await r.clock.advance(100)
    await r.rest()
    r.hands.open = async () => {
      throw new Error('gone')
    }
    r.echo.plug()
    await r.clock.advance(100)
    r.flow.again()
    await r.rest()
    r.flow.nothing()
    expect(r.phase()).toBe('missed')
    expect(r.flow.view().miss).toBe('silent')
    expect(r.hands.permission()).toBe('lasting')
  })

  test('an Echo that comes back while the page does not wait for it is left alone', async () => {
    const r = rig('chrome', true)
    await pick(r, true)
    r.echo.pick()
    r.echo.unplug()
    await r.clock.advance(100)
    expect(r.phase()).toBe('missed')
    const opens = r.echo.calls().opens
    const ignored = async (): Promise<void> => {
      const { phase, misses } = r.flow.view()
      r.echo.plug()
      await r.clock.advance(100)
      r.echo.unplug()
      expect(r.flow.view()).toMatchObject({ phase, misses })
      expect(r.echo.calls().opens).toBe(opens)
    }
    await ignored()
    r.flow.again()
    expect(r.phase()).toBe('off')
    await ignored()
    r.flow.unplugged()
    expect(r.phase()).toBe('rest')
    await ignored()
    await r.clock.advance(10000)
    expect(r.phase()).toBe('plug')
    r.echo.power()
    await r.clock.advance(5200)
    expect(r.phase()).toBe('sent')
  })

  test('a permission that brings nothing back twice is asked for again', async () => {
    const r = rig('chrome', true)
    await pick(r, true)
    r.echo.pick()
    r.echo.unplug()
    await r.clock.advance(100)
    r.echo.plug()
    r.echo.unplug()
    await r.clock.advance(100)
    r.echo.plug()
    await r.clock.advance(100)
    r.echo.unplug()
    expect(r.hands.permission()).toBe('lasting')
    r.flow.again()
    await r.rest()
    r.flow.nothing()
    expect(r.flow.view().miss).toBe('silent')
    r.flow.again()
    await r.rest()
    expect(r.phase()).toBe('plug')
    r.flow.nothing()
    expect(r.phase()).toBe('forgotten')
    r.flow.again()
    await r.rest()
    expect(r.phase()).toBe('pick')
  })

  test('a window left open during a failure is named until it is closed, or used again', async () => {
    const r = rig('chrome', true)
    await pick(r, true)
    r.echo.pick()
    r.echo.unplug()
    await r.clock.advance(100)
    r.flow.again()
    await r.rest()
    r.flow.pick()
    const open = r.hands.open
    r.hands.open = async () => {
      throw new Error('held')
    }
    r.echo.plug()
    await r.clock.advance(100)
    expect(r.flow.view()).toMatchObject({ phase: 'missed', miss: 'busy', leftover: true })
    r.hands.open = open
    r.flow.again()
    expect(r.flow.view().leftover).toBe(true)
    await r.rest()
    r.flow.nothing()
    r.flow.again()
    await r.rest()
    r.flow.nothing()
    expect(r.flow.view()).toMatchObject({ phase: 'forgotten', misses: 4, leftover: true })
    r.flow.again()
    await r.rest()
    const { requests } = r.echo.calls()
    r.flow.pick()
    expect(r.flow.view()).toMatchObject({ phase: 'asking', leftover: false })
    expect(r.echo.calls().requests).toBe(requests)
    r.echo.power()
    await r.clock.advance(5200)
    expect(r.phase()).toBe('sent')
  })

  test.each(['late', 'refused', 'never'])('an opening that is slow cannot be overtaken by the person (%s)', async (end) => {
    const r = rig('chrome')
    await r.start()
    r.flow.pick()
    const open = r.hands.open
    let closed = 0
    r.hands.open = async (port) => {
      await new Promise<void>((resolve) => void r.clock.after({ late: 4000, refused: 1000, never: 1e9 }[end]!, resolve))
      if (end === 'refused') throw new Error('held')
      const opened = await open(port)
      return { ...opened, close: async () => (closed++, opened.close()) }
    }
    r.echo.plug()
    r.echo.pick()
    await r.clock.advance(500)
    expect(r.phase()).toBe('sending')
    r.flow.nothing()
    r.flow.pick()
    r.flow.again()
    expect(r.phase()).toBe('sending')
    await r.clock.advance(2500)
    expect(r.flow.view()).toMatchObject({ phase: 'missed', miss: 'gone', misses: 1 })
    if (end === 'late') r.echo.plug()
    r.flow.again()
    await r.rest()
    expect(r.phase()).toBe('pick')
    expect(r.echo.written()).toEqual([])
    r.hands.open = open
    r.flow.pick()
    r.echo.power()
    await r.clock.advance(5200)
    expect(r.echo.pick()).toBe(true)
    await r.clock.advance(200)
    expect(r.phase()).toBe('sent')
    expect(closed).toBe(0)
  })

  test('a port that opens after its time is closed again', async () => {
    const r = rig('chrome')
    await r.start()
    r.flow.pick()
    let closed = 0
    let answer: (port: Port) => void = () => {}
    r.hands.open = () => new Promise((resolve) => (answer = resolve))
    r.echo.plug()
    r.echo.pick()
    await r.clock.advance(3000)
    expect(r.phase()).toBe('missed')
    answer({ send: async () => {}, onData: () => {}, onLost: () => {}, close: async () => void closed++ })
    await r.clock.advance(100)
    expect(closed).toBe(1)
    expect(r.phase()).toBe('missed')
  })

  test('only one request is open at a time', async () => {
    const r = rig('chrome')
    await r.start()
    r.flow.pick()
    r.flow.pick()
    void r.hands.request()
    expect(r.echo.calls().requests).toBe(1)
    expect(LOADER).toEqual({ usbVendorId: 0x0e8d, usbProductId: 0x2000 })
  })
})

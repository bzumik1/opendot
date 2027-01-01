import { afterEach, describe, expect, test } from 'vitest'
import { join } from 'node:path'
import { RamImage, send } from '../../src/core/bl2usb'
import { sha, unbase64, utf8, type Bytes } from '../../src/core/bytes'
import { Od1, type Port } from '../../src/core/od1'
import { Ol1 } from '../../src/core/ol1'
import { checkApproved, FIT, openApproved, parseSums, SYSTEM } from '../../src/core/package'
import { buildId, recordImage, type SlotRecord } from '../../src/core/record'
import { offer, openRelease } from '../../src/core/release'
import { parseReport, reportCommand, type Report } from '../../src/core/report'
import { bytesSource } from '../../src/core/store'
import { inspectNewPair } from '../../src/core/uboot'
import { openPort } from '../../src/host/serial'
import { LOADER as BL2 } from '../../src/host/web-serial'
import { busSerial } from '../../testkit/bus-serial'
import { usbEcho, type EchoOptions, type SimulatedEcho } from '../../testkit/usb-echo'
import { testRelease } from '../../testkit/usb-release'
import { ramImage } from '../../testkit/web-release'

const release = testRelease()
const { usb, device: ids, flasherFits } = release.plan
const LOADER = { usbVendorId: usb.loader.vendorId, usbProductId: usb.loader.productId }
const INSTALLER = { usbVendorId: usb.installer.vendorId, usbProductId: usb.installer.productId }
const OPENDOT = { usbVendorId: ids.serial.vendor, usbProductId: ids.serial.product }
const file = (name: string): Bytes => release.files.get(name) as Bytes
const ram = RamImage.of(unbase64(release.ramUboot), sha(unbase64(release.ramUboot)))
const NONCE = '0123456789abcdef'

const open: SimulatedEcho[] = []

afterEach(async () => {
  for (const echo of open.splice(0)) await echo.dispose()
})

const rig = async (options: EchoOptions = {}, allowed: 'all' | 'none' = 'all') => {
  const echo = await usbEcho({ release, window: 2000, boot: 100, trial: 12000, ...options })
  open.push(echo)
  const serial = busSerial(echo, { allowed })
  const arrived: SerialPort[] = []
  let wake = (): void => {}
  serial.addEventListener('connect', (event) => {
    arrived.push(event.target as SerialPort)
    wake()
  })
  await serial.getPorts()

  const next = async (wanted: SerialPortInfo): Promise<Port> => {
    while (arrived.length === 0) await new Promise<void>((resolve) => (wake = resolve))
    const port = arrived.shift() as SerialPort
    expect(port.getInfo()).toEqual(wanted)
    return openPort(serial, port)
  }

  const bl2 = async (): Promise<void> => {
    const port = await next(BL2)
    expect(await send(port, ram, () => {})).toBe('confirmed')
    await port.close()
  }

  const loader = async (): Promise<Ol1> => {
    await bl2()
    return new Ol1(await next(LOADER))
  }

  const installer = async (): Promise<Od1> => {
    const ol = await loader()
    await ol.hello()
    expect(await ol.boot(await ol.load(bytesSource(file('file-flasher')), flasherFits))).toBe('confirmed')
    await ol.close()
    const od = new Od1(await next(INSTALLER), { root: join(echo.device.base, 'root'), idle: 30000, poll: 50 })
    await od.start()
    return od
  }

  return { echo, serial, arrived, next, loader, installer }
}

const run = async (od: Od1, ...words: string[]): Promise<string[]> => {
  const { code, lines } = await od.flash(words)
  expect(code, lines.join('\n')).toBe(0)
  return lines
}

const put = async (od: Od1, name: string, data: Bytes): Promise<[string, string]> => [od.path(name), await od.put(name, bytesSource(data))]

const unit = (echo: SimulatedEcho): string => sha(echo.volume('idme_nand') as Bytes)

const record = (seq: number, change: Partial<SlotRecord> = {}): Bytes => {
  const build = buildId(file(SYSTEM))
  return recordImage({ seq, active: 'b', flags: 7, maxFail: 3, buildA: build, buildB: build, ...change })
}

const terminal = (port: Port) => {
  let text = ''
  let lost = false
  let wake = (): void => {}
  port.onData((data) => {
    text += new TextDecoder().decode(data)
    wake()
  })
  port.onLost(() => {
    lost = true
    wake()
  })
  const until = async (end: string): Promise<string> => {
    while (!text.includes(end)) {
      if (lost) throw new Error(`the Echo went away before it said ${JSON.stringify(end)}`)
      await new Promise<void>((resolve) => (wake = resolve))
    }
    const at = text.indexOf(end) + end.length
    const out = text.slice(0, at)
    text = text.slice(at)
    return out
  }
  const type = async (line: string, end = '# '): Promise<string> => {
    await port.send(utf8(`${line}\n`))
    await until(line)
    return until(end)
  }
  const report = async (): Promise<Report> => parseReport(await type(reportCommand(NONCE)), NONCE)
  return { until, type, report }
}

describe('the test release', () => {
  test('is signed, complete and fits the simulated Echo', () => {
    const opened = openRelease(release.plan, utf8(release.json), utf8(release.signature))
    for (const { name, bytes, sha256 } of opened.files) expect([file(name).length, sha(file(name))]).toEqual([bytes, sha256])
    expect(opened.files.length).toBe(release.files.size)
    expect(offer(release.plan, release)).toMatchObject({ kind: 'ready' })
    expect(flasherFits).toContain(sha(file('file-flasher')))
    const approver = (JSON.parse(release.json) as { approver: string }).approver
    const [fit, system] = [FIT, SYSTEM].map((name) => ({ bytes: file(name).length, sha256: sha(file(name)), full: '' }))
    const [version] = [...parseSums(new TextDecoder().decode(file('file-sums'))).keys()]
    expect(() => checkApproved(openApproved(file('file-approved'), approver), [{ version: version!, fit: fit!, system: system! }])).not.toThrow()
    expect(() => inspectNewPair(file('file-uboot_a'), file('file-uboot_b'))).not.toThrow()
  })
})

describe('the simulated Echo on USB', { timeout: 180000 }, () => {
  test('goes through all stages, keeps what was written and ends as an installed OpenDot', async () => {
    const { echo, next, loader, installer } = await rig()
    echo.plug()

    let od = await installer()
    await run(od, 'attach', unit(echo))
    const system = await put(od, 'system', file(SYSTEM))
    const boot = await put(od, 'boot', file(FIT))
    await run(od, 'write', 'system_b', ...system)
    await run(od, 'write', 'boot_b', ...boot)
    await run(od, 'write', 'cache', ...(await put(od, 'one', record(1, { flags: 6, buildA: '0'.repeat(16) }))))
    await run(od, 'write', 'system_a', ...system)
    await run(od, 'write', 'boot_a', ...boot)
    await run(od, 'write', 'cache', ...(await put(od, 'two', record(2))))
    await run(od, 'detach')
    await od.reboot()

    const ol = await loader()
    const first = await ol.hello()
    await ol.trial(2)
    await expect(ol.boot('0'.repeat(64))).rejects.toMatchObject({ code: 'E_POWER' })
    expect(await ol.hello()).toMatchObject({ boot: first.boot, nand: 'read' })
    await expect(ol.load(bytesSource(file('file-flasher')), flasherFits)).rejects.toMatchObject({ code: 'E_POWER' })
    echo.unplug()
    echo.plug()

    od = await installer()
    await run(od, 'attach', unit(echo))
    await run(od, 'verify', 'system_b', String(file(SYSTEM).length), sha(file(SYSTEM)))
    await run(od, 'write-pair', ...(await put(od, 'a', file('file-uboot_a'))), ...(await put(od, 'b', file('file-uboot_b'))))
    await run(od, 'detach')
    await od.reboot()
    expect(echo.volume('uboot_a')).toEqual(file('file-uboot_a'))

    await next(BL2).then((port) => port.close())
    let shell = terminal(await next(OPENDOT))
    await shell.until('login: ')
    await shell.type('root')
    const normal = await shell.report()
    expect(normal).toMatchObject({ slot: 'b', trial: 0, seq: 2, reason: 'normal' })
    expect(normal.fit).toBe(sha(file(FIT)))
    expect(await shell.type('ls')).toContain('ls: not found')

    const restart = (boot: string): string => `[ "$(cat /proc/sys/kernel/random/boot_id)" = "${boot}" ] && /usr/sbin/opendot-ota-restart try-a; echo OD1R''${NONCE}`
    await shell.type(restart(normal.boot.replace(/^./, (digit) => (digit === '0' ? '1' : '0'))), `OD1R${NONCE}`)
    expect(echo.seen()).not.toContain('opendot try-a')
    await shell.type(restart(normal.boot), '\r\n')
    await next(BL2).then((port) => port.close())
    shell = terminal(await next(OPENDOT))
    await shell.until('login: ')
    await shell.type('root')
    const tried = await shell.report()
    expect(tried).toMatchObject({ slot: 'a', trial: 1, seq: 2, reason: 'trial' })
    expect((await shell.report()).boot).toBe(tried.boot)

    await next(BL2).then((port) => port.close())
    shell = terminal(await next(OPENDOT))
    await shell.until('login: ')
    echo.unplug()
    echo.plug()
    await next(BL2).then((port) => port.close())
    shell = terminal(await next(OPENDOT))
    await shell.until('login: ')
    await shell.type('root')
    expect(await shell.report()).toMatchObject({ slot: 'b', trial: 0 })

    const seen = echo.seen()
    expect(seen.slice(0, 7)).toEqual(['plugged', 'bl2', 'bl2 started the loader', 'loader', 'loader HELLO', 'loader LOAD', 'loader CHECK'])
    expect(seen.filter((event) => event.startsWith('installer flash write')).map((event) => event.split(' ')[2])).toEqual([
      'write', 'write', 'write', 'write', 'write', 'write', 'write-pair',
    ])
    expect(seen.filter((event) => event.startsWith('opendot ') && /normal|trial/.test(event))).toEqual(['opendot b normal', 'opendot a trial', 'opendot b normal', 'opendot b normal'])
  })

  test('starts the original system without any USB device when nobody answers in the window', async () => {
    const { echo, serial, arrived } = await rig({ window: 200 })
    const before = echo.volume('userdata')
    const loaders = echo.volume('uboot_a')
    echo.plug()
    await expect.poll(() => echo.seen(), { timeout: 20000 }).toEqual(['plugged', 'bl2', 'bl2 missed', 'original'])
    expect(arrived.length).toBe(1)
    expect(await serial.getPorts()).toEqual([])
    expect(echo.volume('userdata')).not.toEqual(before)
    expect(echo.volume('uboot_a')).toEqual(loaders)
  })

  test('starts from the flash when the loader of the factory got another image', async () => {
    const { echo, next } = await rig()
    const other = ramImage()
    other[other.length - 1]! ^= 1
    echo.plug()
    const port = await next(BL2)
    await send(port, RamImage.of(other, sha(other)), () => {})
    await expect.poll(() => echo.seen(), { timeout: 20000 }).toEqual(['plugged', 'bl2', 'bl2 refused the image', 'original'])
  })

  test('gives an answer that the page refuses when there is no slot record', async () => {
    const { echo, loader } = await rig()
    echo.plug()
    const ol = await loader()
    await ol.hello()
    await expect(ol.trial(2)).rejects.toMatchObject({ code: 'E_DRYRUN', message: expect.stringContaining('rec=none') })
  })

  test('can lose its power in every stage', async () => {
    const { echo, next, loader, installer } = await rig()
    echo.plug()
    const bl2 = await next(BL2)
    const sending = send(bl2, ram, () => {})
    echo.unplug()
    await expect(sending).rejects.toMatchObject({ code: 'E_LINK' })
    await expect(bl2.send(utf8('x'))).rejects.toMatchObject({ code: 'E_LINK' })
    await bl2.close()

    echo.plug()
    const ol = await loader()
    const greeting = ol.hello()
    echo.unplug()
    await expect(greeting).rejects.toMatchObject({ code: 'E_LINK' })
    await ol.close()

    echo.plug()
    const od = await installer()
    await run(od, 'attach', unit(echo))
    const system = await put(od, 'system', file(SYSTEM))
    echo.device.faults({ tear: { volume: 'system_b' } })
    await expect(od.flash(['write', 'system_b', ...system])).rejects.toMatchObject({ code: 'E_LINK' })
    await od.close()
    echo.unplug()
    expect(echo.device.torn('system_b')).toBe(true)

    echo.plug()
    const again = await installer()
    const asking = again.hello()
    echo.unplug()
    await expect(asking).rejects.toMatchObject({ code: 'E_LINK' })
    expect(echo.seen().at(-1)).toBe('unplugged')
  })
})

describe('the browser in front of it', { timeout: 60000 }, () => {
  test('asks for a click, offers what fits and forgets a device without a serial number', async () => {
    const { echo, serial, arrived } = await rig({}, 'none')
    await expect(serial.requestPort()).rejects.toMatchObject({ name: 'SecurityError' })
    serial.hand.click()
    const request = serial.requestPort({ filters: [BL2] })
    expect(serial.hand.pick()).toBe(false)
    echo.plug()
    await expect.poll(() => serial.hand.offered(), { timeout: 20000 }).toEqual([BL2])
    expect(serial.hand.pick()).toBe(true)
    const port = await request
    expect(await serial.getPorts()).toEqual([port])
    await send(await openPort(serial, port), ram, () => {})

    serial.hand.click()
    const second = serial.requestPort({ filters: [LOADER] })
    await expect.poll(() => serial.hand.pick(), { timeout: 20000 }).toBe(true)
    await port.open({ baudRate: 115200 }).catch((error: DOMException) => expect(error.name).toBe('InvalidStateError'))
    const opened = await second
    await opened.open({ baudRate: 115200 })
    await expect(opened.open({ baudRate: 115200 })).rejects.toMatchObject({ name: 'InvalidStateError' })
    const reader = opened.readable!.getReader()
    const reading = reader.read()
    echo.unplug()
    await expect(reading).rejects.toMatchObject({ name: 'NetworkError' })
    expect(arrived).toEqual([])

    serial.hand.click()
    const third = serial.requestPort()
    serial.hand.cancel()
    await expect(third).rejects.toMatchObject({ name: 'NotFoundError' })
  })
})

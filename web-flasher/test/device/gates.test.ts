import { existsSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { utf8 } from '../../src/core/bytes'
import { plan } from '../../src/core/plan'
import { bytesSource } from '../../src/core/store'
import { isOld, stages } from './stages'

const { from, make } = stages('attach-1', 'attach-2', 'attach-4')

describe('gates', () => {
  test('nothing can be done out of order', async () => {
    const bench = make()
    const engine = await bench.engine()
    for (const step of plan.forward.slice(1)) {
      await expect(engine.act({ type: 'step', at: `forward/${step.id}`, input: {} })).rejects.toMatchObject({ code: 'E_STATE' })
    }
    await expect(engine.act({ type: 'step', at: 'forward/preflight', input: { confirm: ['unit'] } })).rejects.toMatchObject({ code: 'E_CONFIRM' })
    await expect(engine.act({ type: 'rollback', at: 'forward/preflight', input: { phrase: 'GO BACK' } })).rejects.toMatchObject({ code: 'E_STATE' })
    await expect(engine.act({ type: 'reveal' })).rejects.toMatchObject({ code: 'E_STATE' })
  })

  test('a backup changed on the disk stops the first write', async () => {
    const bench = from('attach-1')
    const file = join(bench.root, 'session/backup/mtd7/0002')
    const data = readFileSync(file)
    data[1000] = (data[1000] as number) ^ 1
    writeFileSync(file, data)
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_BACKUP' })
    expect(existsSync(join(bench.base, 'root/sys/class/ubi/ubi0'))).toBe(false)
    isOld(bench)
  })

  test('a restarted flasher makes the flash compared again before the first write', async () => {
    const bench = from('attach-1')
    bench.power()
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_AGAIN' })
    expect(engine.snapshot().at).toBe('forward/backup')
    const file = statSync(join(bench.root, 'session/backup/mtd7/0001')).mtimeMs
    await bench.drive(engine)
    expect(statSync(join(bench.root, 'session/backup/mtd7/0001')).mtimeMs).toBe(file)
    expect(engine.snapshot().at).toBe('forward/adopt')
  })

  test('another Echo is refused before the flash is opened for writing', async () => {
    const bench = from('attach-2')
    const peb = JSON.parse(readFileSync(join(bench.root, 'session/session.json'), 'utf8')).idmePeb as number
    const flash = join(bench.base, 'root/dev/mtd7')
    const data = readFileSync(flash)
    data.fill(0x33, peb * 278528 + 5000, peb * 278528 + 9000)
    writeFileSync(flash, data)
    bench.power()
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-2', input: {} })).rejects.toMatchObject({ code: 'E_DEVICE' })
    expect(existsSync(join(bench.base, 'root/sys/class/ubi/ubi0'))).toBe(false)
  })

  test('another Echo behind an equal flash image is refused by its fingerprint and closed again', async () => {
    const bench = from('attach-1')
    const file = join(bench.base, 'vol/idme_nand')
    const data = readFileSync(file)
    data[700] = (data[700] as number) ^ 1
    writeFileSync(file, data)
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_DEVICE' })
    expect(existsSync(join(bench.base, 'root/sys/class/ubi/ubi0'))).toBe(false)
    expect(JSON.stringify(engine.snapshot())).not.toMatch(/(?:unit|fingerprint is) [0-9a-f]{64}/)
  })

  test('satellite.args that set an output are refused', async () => {
    const early = make()
    const engine = await early.engine()
    await early.drive(engine, 'keys')
    const put = (text: string): Promise<void> => engine.putFile('stage/satellite.args', bytesSource(utf8(text)))
    for (const text of ['--output=x\n', '--volume=1\n\t --Output x\n', '--volume=1\n\r\v\f--output=x\n', '--mic=Speaker0\n']) {
      await expect(put(text), text).rejects.toMatchObject({ code: 'E_KEYS' })
      expect(existsSync(join(early.store.root, 'keys/stage/satellite.args'))).toBe(false)
    }
    await put('--gain=1\r--output=x\n')
    await put('--gain=2\n')
    expect(existsSync(join(early.store.root, 'keys/stage/satellite.args'))).toBe(true)
  })

  test('a flash changed behind the back of the session is refused', async () => {
    const bench = from('attach-2')
    const file = join(bench.base, 'vol/boot_b')
    const data = readFileSync(file)
    data[600] = (data[600] as number) ^ 1
    writeFileSync(file, data)
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-2', input: {} })).rejects.toMatchObject({ code: 'E_FLASHSTATE' })
  })

  test('uboot_b needs fit-sha256 from the new U-Boot', async () => {
    const bench = from('attach-4')
    const engine = await bench.engine()
    await bench.drive(engine, 'fit-1')
    const report = bench.report(engine)
    const body = report.replace(/^OPENDOT-REPORT 1 /, '').replace(/ sum=.*/s, '').replace(/fit=[0-9a-f]{64}/, 'fit=none')
    const { createHash } = await import('node:crypto')
    const forged = `OPENDOT-REPORT 1 ${body} sum=${createHash('sha256').update(body).digest('hex').slice(0, 8)}`
    await expect(engine.act({ type: 'step', at: 'forward/fit-1', input: { report: forged, cut: true } })).rejects.toMatchObject({ code: 'E_REPORT' })
    await expect(engine.act({ type: 'step', at: 'forward/fit-1', input: { report } })).rejects.toMatchObject({ code: 'E_CONFIRM' })
    await expect(engine.act({ type: 'step', at: 'forward/uboot-b', input: {} })).rejects.toMatchObject({ code: 'E_STATE' })
    await engine.act({ type: 'step', at: 'forward/fit-1', input: { report, cut: true } })
    await expect(engine.act({ type: 'step', at: 'forward/fit-2', input: { report, cut: true } })).rejects.toMatchObject({ code: 'E_REPORT' })
    expect(bench.volume('uboot_b').equals(bench.original('uboot_b'))).toBe(true)
  })

  test('files with no place, too large files and late files are refused', async () => {
    const bench = from('attach-1')
    const engine = await bench.engine()
    const file = bytesSource(new Uint8Array(10))
    for (const role of ['../x', 'package/../../x', 'package/1.0/evil', 'public/device.seed', 'stage/api.key', 'session.json', '']) {
      await expect(engine.putFile(role, file)).rejects.toMatchObject({ code: 'E_ARGS' })
    }
    await expect(engine.putFile('uboot', file)).rejects.toMatchObject({ code: 'E_STATE' })
    await expect(make().engine().then((fresh) => fresh.putFile('approved', bytesSource(new Uint8Array(20000))))).rejects.toMatchObject({ code: 'E_SIZE' })
  })

  test('the release can be changed until the flash is opened', async () => {
    const early = from('attach-1')
    const engine = await early.engine()
    expect(engine.snapshot().canGoBack).toBe(true)
    await engine.act({ type: 'back', at: 'forward/attach-1' })
    expect(engine.snapshot().at).toBe('forward/package')
    const late = await from('attach-2').engine()
    await expect(late.act({ type: 'back', at: 'forward/attach-2' })).rejects.toMatchObject({ code: 'E_STATE' })
  })
})

import { copyFileSync, cpSync, existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, test } from 'vitest'
import { sha } from '../../src/core/bytes'
import { plan } from '../../src/core/plan'
import { stages, written } from './stages'

const { make } = stages()

describe('the installation', () => {
  test('runs whole, in the fixed order, with short lines, and leaves other volumes alone', async () => {
    const bench = make()
    const before = bench.userdata()
    const engine = await bench.engine()
    await bench.drive(engine)
    const { verified, at, error, log } = engine.snapshot()
    expect(error).toBeNull()
    expect(at).toBe('forward/adopt')
    expect(written(verified)).toEqual(['system_b', 'boot_b', 'cache', 'cache', 'system_a', 'boot_a', 'cache', 'uboot_a', 'uboot_b'])
    expect(bench.longest).toBeLessThan(512)
    for (const { name } of plan.volumes.filter((volume) => !plan.writable.includes(volume.name))) {
      expect(bench.volume(name).equals(bench.original(name)), name).toBe(true)
    }
    const after = bench.userdata()
    for (const [name, data] of Object.entries(before)) if (name.startsWith('techo5-linux/')) expect(after[name]).toBe(data)
    expect(Object.keys(after)).toEqual(expect.arrayContaining([
      'opendot/api.key', 'opendot/name', 'opendot/satellite.args', 'opendot/ota/approver.pub', 'opendot/ota/control.pub',
      'opendot/ota/controller.pub', 'opendot/ota/device.seed', 'opendot/ota/install.pub',
    ]))
    const key = await engine.act({ type: 'reveal' })
    expect(Buffer.from(after['opendot/api.key'] as string, 'hex').toString()).toBe(`${bench.mac()} ${key}\n`)
    const text = JSON.stringify({ log, verified }) + readFileSync(join(bench.root, 'session/session.json'), 'utf8')
    const seed = readFileSync(join(bench.root, 'session/keys/stage/ota/device.seed'))
    for (const secret of [key as string, seed.toString('hex'), bench.mac(), bench.mac().toLowerCase()]) expect(text.includes(secret)).toBe(false)
    const unit = sha(new Uint8Array(bench.volume('idme_nand')))
    expect(JSON.stringify(engine.snapshot())).not.toContain(unit)
    expect(log.join('\n')).toContain('unit (not shown)')
    expect(existsSync(join(bench.base, 'root/run/od1/files/stage'))).toBe(false)
  })

  test.runIf(process.env.OPENDOT_EXPORT)('leaves a session that the companion can open', async () => {
    const bench = make()
    await bench.drive(await bench.engine(), 'uboot-b')
    const target = process.env.OPENDOT_EXPORT as string
    cpSync(join(bench.root, 'session'), join(target, 'session'), { recursive: true })
    copyFileSync(join(bench.base, 'plan.json'), join(target, 'plan.json'))
  })

  test('continues from session.json after every single action', async () => {
    const bench = make()
    for (let round = 0; round < 60; round++) {
      const engine = await bench.engine()
      const { at, position } = engine.snapshot()
      const step = plan.forward[position] as (typeof plan.forward)[number]
      if (step.kind === 'finish') break
      await bench.next(engine, at, step)
      await engine.act({ type: 'unlink' })
    }
    expect((await bench.engine()).snapshot().at).toBe('forward/adopt')
  })
})

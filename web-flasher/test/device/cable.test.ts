import { chmodSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { afterEach, describe, expect, test, vi } from 'vitest'
import { stages, written } from './stages'

const { make, from } = stages('backup', 'attach-1')

afterEach(() => vi.unstubAllEnvs())

describe('faults on the cable', () => {
  test('a shell that greets long before its prompt is not interrupted while it starts', async () => {
    const bench = make()
    const slow = join(bench.root, 'slow-shell')
    writeFileSync(slow, '#!/bin/sh\necho greeting\nsleep 1\nPS1="~ # " exec sh -i\n')
    chmodSync(slow, 0o755)
    vi.stubEnv('OPENDOT_BUSYBOX', slow)
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    expect(engine.snapshot().link).toBe('serial')
  })

  test('flipped bits in both directions are found and sent again', async () => {
    const bench = from('backup')
    bench.corrupt = [
      ...Array.from({ length: 12 }, (_, i) => ({ at: 40000 + i * 700001, inbound: true })),
      ...Array.from({ length: 6 }, (_, i) => ({ at: 60000 + i * 400003, inbound: false })),
    ]
    const engine = await bench.engine()
    await bench.drive(engine, 'cold-a')
    expect(bench.flipped).toBeGreaterThan(10)
    expect(written(engine.snapshot().verified)).toEqual(['system_b', 'boot_b', 'cache'])
  })

  test('a pulled cable during a transfer continues where it stopped', async () => {
    const bench = from('attach-1')
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    bench.dropAfter = bench.sent + 400000
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_LINK' })
    expect(engine.snapshot().link).toBe('none')
    expect(engine.snapshot().at).toBe('forward/system-b')
    const before = bench.sent
    await bench.drive(engine, 'cold-a')
    expect(bench.sent - before).toBeLessThan(1300000)
    await bench.drive(engine)
    expect(engine.snapshot().at).toBe('forward/adopt')
  })

  test('a readback that differs never counts as written', async () => {
    const bench = from('attach-1')
    bench.faults({ flip: 'boot_b' })
    const engine = await bench.engine()
    await engine.act({ type: 'link', link: 'serial' })
    await expect(engine.act({ type: 'step', at: 'forward/attach-1', input: {} })).rejects.toMatchObject({ code: 'E_FLASH' })
    expect(engine.snapshot().at).toBe('forward/boot-b')
    expect(written(engine.snapshot().verified)).toEqual(['system_b'])
    await bench.drive(engine, 'cold-a')
  })
})

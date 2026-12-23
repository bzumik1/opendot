import { execFileSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterAll, describe, expect, test } from 'vitest'
import { buildId, recordImage } from '../../src/core/record'
import { squashfs } from './vectors'

const dir = process.env.OPENDOT_KIT_DIR ?? new URL('../../../tools/usb-flasher', import.meta.url).pathname
const script = join(dir, 'make_record.py')
const work = mkdtempSync(join(tmpdir(), 'opendot-record-'))
afterAll(() => rmSync(work, { recursive: true, force: true }))

describe.skipIf(!existsSync(script))('records against make_record.py', () => {
  const systems = { a: squashfs(5000, 8192, 13, 1), b: squashfs(70000, 73728, 3, 7) }
  writeFileSync(join(work, 'a.sqfs'), systems.a)
  writeFileSync(join(work, 'b.sqfs'), systems.b)

  test.each([
    [1, 'a', 'a'],
    [9, 'b', 'ab'],
    [4294967294, 'a', 'ab'],
    [1003, 'b', 'b'],
  ] as const)('seq %i active %s bootable %s', (seq, active, bootable) => {
    const out = join(work, `r-${seq}-${active}-${bootable}`)
    const args = [script, '--seq', String(seq), '--active', active, out]
    if (bootable.includes('a')) args.splice(1, 0, '--system-a', join(work, 'a.sqfs'))
    if (bootable.includes('b')) args.splice(1, 0, '--system-b', join(work, 'b.sqfs'))
    execFileSync('python3', ['-I', ...args], { stdio: 'pipe' })
    const record = {
      seq,
      active,
      flags: 4 | (bootable.includes('a') ? 1 : 0) | (bootable.includes('b') ? 2 : 0),
      maxFail: 3,
      buildA: bootable.includes('a') ? buildId(systems.a) : '0000000000000000',
      buildB: bootable.includes('b') ? buildId(systems.b) : '0000000000000000',
    }
    expect(Buffer.from(recordImage(record)).equals(readFileSync(out))).toBe(true)
  })
})

describe.skipIf(existsSync(script))('records against make_record.py (skipped)', () => {
  test.skip('make_record.py was not found; set OPENDOT_KIT_DIR', () => {})
})

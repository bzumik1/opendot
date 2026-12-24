import { expect, test } from 'vitest'
import { runBackup } from '../../src/core/backup'
import { utf8 } from '../../src/core/bytes'
import { Od1, type Port } from '../../src/core/od1'
import { plan } from '../../src/core/plan'
import { MemoryStore } from '../../src/core/store'

const { peb, page, oob } = plan.limits
const { mtdCount, ubiMtd } = plan.device

const echo = (sizes: string[]): Od1 => {
  let listener: (data: Uint8Array) => void = () => {}
  const say = (mark: string, text: string): void => listener(utf8(`OD1 ${mark} ${text}\r\n`))
  const port: Port = {
    send: async (data) => {
      const found = /od1\.sh ([0-9a-f]+) [0-9a-f]{8} (\S+)/.exec(new TextDecoder().decode(data))
      if (!found) return
      const [, mark = '', command] = found
      queueMicrotask(() => {
        if (command !== 'mtd') return say(mark, 'ERR E_PASSED the geometry was accepted')
        sizes.forEach((size, index) => say(mark, `MTD ${index} ${size} ${peb} ${page} ${oob} ${index === ubiMtd ? '0x400 ubi0' : '0x0 part'}`))
        say(mark, 'OK')
      })
    },
    onData: (next) => {
      listener = next
    },
    onLost: () => {},
    close: async () => {},
  }
  return new Od1(port, { idle: 500 })
}

const small = 4 * peb
const rest = 2 ** 32 - (mtdCount - 1) * small
const refused = (mtd: number) => ({ code: 'E_DEVICE', message: `The flash partition mtd${mtd} is not the one this kit knows.` })

test.each([
  ['of exactly 4 GiB together are taken', ubiMtd, String(rest), { code: 'E_PASSED' }],
  ['of more than 4 GiB together are refused', ubiMtd, String(rest + peb), refused(ubiMtd)],
  ['with a size that is no safe integer are refused', 1, '10000000000000000000', refused(1)],
])('partitions %s', async (_, at, size, wanted) => {
  const sizes = Array.from({ length: mtdCount }, (__, index) => (index === at ? size : String(small)))
  await expect(runBackup(echo(sizes), new MemoryStore(), 'boot-one', () => {}, async () => {})).rejects.toMatchObject(wanted)
})

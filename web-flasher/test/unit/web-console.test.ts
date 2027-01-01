import { expect, test } from 'vitest'
import { utf8 } from '../../src/core/bytes'
import { Console } from '../../src/core/web/console'
import { fakeClock } from '../../testkit/fake-clock'

test('a very large piece of output before the answer does not break the console', async () => {
  let give: (data: Uint8Array) => void = () => {}
  const clock = fakeClock()
  const shell = new Console({
    send: async (data) => {
      const line = new TextDecoder().decode(data)
      const mark = /OD1R''([0-9a-f]+)/.exec(line)?.[1]
      queueMicrotask(() => give(utf8(mark ? `${'x'.repeat(400000)}answer OD1R${mark}\r\n# ` : '# ')))
    },
    onData: (listener) => void (give = listener),
    onLost: () => {},
    close: async () => {},
  }, clock)
  expect(await clock.finish(shell.run('true'))).toMatch(/x{1000}answer OD1R[0-9a-f]+/)
})

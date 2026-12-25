import { expect, test } from 'vitest'
import { utf8 } from '../../src/core/bytes'
import { Fastboot } from '../../src/core/fastboot'

const chatter = (messages: number): Fastboot => {
  let left = messages
  return new Fastboot({
    send: async () => {},
    receive: async () => utf8(left-- > 0 ? 'INFOworking' : 'OKAYdone'),
    close: async () => {},
  })
}

test('more than 1024 messages before an answer stop the command', async () => {
  await expect(chatter(1024).variable('product')).resolves.toBe('done')
  await expect(chatter(1025).variable('product')).rejects.toMatchObject({ code: 'E_FASTBOOT', message: 'U-Boot sent too many messages.' })
})

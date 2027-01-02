import { expect, test } from 'vitest'
import { garbled } from '../../testkit/device'

test('a damaged command line never gets a character that means something to the shell', () => {
  for (let byte = 0x20; byte < 0x7f; byte++) {
    const out = garbled(byte)
    const changed = out ^ byte
    expect(String.fromCharCode(out), String.fromCharCode(byte)).toMatch(/^[0-9A-Za-z]$/)
    expect(changed & (changed - 1), String.fromCharCode(byte)).toBe(0)
    expect(changed, String.fromCharCode(byte)).not.toBe(0)
  }
})

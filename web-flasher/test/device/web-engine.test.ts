import { afterAll, beforeAll, describe, expect, test, vi } from 'vitest'
import type { Bytes } from '../../src/core/bytes'
import { macHash, readApiKey } from '../../src/core/keys'
import { FIT, SYSTEM } from '../../src/core/package'
import { buildId, readRecord } from '../../src/core/record'
import { parseReport } from '../../src/core/report'
import { DeviceUnit } from '../../testkit/device-unit'
import { webRig } from '../../testkit/web-rig'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))

const IMAGES = [['system_a', SYSTEM], ['system_b', SYSTEM], ['boot_a', FIT], ['boot_b', FIT], ['uboot_a', 'uboot_a'], ['uboot_b', 'uboot_b']] as const

let unit: DeviceUnit
let factory: DeviceUnit

beforeAll(() => {
  factory = new DeviceUnit()
  unit = new DeviceUnit(factory)
})

afterAll(() => {
  factory.dispose()
  unit.dispose()
})

describe('a whole installation in the page', () => {
  test('goes from the first contact to the report of the reserve system and leaves every volume as it should be', async () => {
    const r = webRig(unit)
    const bars: { stage: number; overall: number }[] = []
    r.client.subscribe(() => {
      const { stage, work } = r.simple()
      if (work) bars.push({ stage, overall: work.overall })
    })
    await r.install()

    const { files } = unit.kit()
    const mac = unit.file('userdata/techo5-linux/wlan-mac').toString().trim()
    const key = await r.client.act({ type: 'reveal' })
    expect(r.simple()).toMatchObject({
      screen: 'done', problem: null, untouched: false,
      result: { started: true, reserve: 'checked', name: `opendot-${mac.replaceAll(':', '').slice(-6)}` },
    })
    expect(key).toBe(readApiKey(new Uint8Array(unit.file('userdata/opendot/api.key'))).key)
    for (const [volume, role] of IMAGES) {
      const image = files.get(role) as Bytes
      const data = unit.volume(volume)
      expect(data.subarray(0, image.length).equals(image), volume).toBe(true)
      expect(data.subarray(image.length).every((byte) => byte === 0xff), `${volume} behind the image`).toBe(true)
    }
    const build = buildId(files.get(SYSTEM) as Bytes)
    expect(readRecord(unit.volume('cache'))).toEqual({ seq: 2, active: 'b', flags: 7, maxFail: 3, buildA: build, buildB: build })
    for (const { name } of r.rules.volumes.filter((volume) => !r.rules.writable.includes(volume.name))) {
      expect(unit.volume(name).equals(factory.volume(name)), name).toBe(true)
    }
    expect(Object.keys(unit.userdata())).toEqual([
      'data/factory.prop', 'opendot.before.tar', 'opendot/api.key', 'techo5-linux/authorized_keys',
      'techo5-linux/dropbear/dropbear_ed25519_host_key', 'techo5-linux/wlan-mac', 'techo5-linux/wpa_supplicant.conf',
    ])
    expect(unit.userdata()['data/factory.prop']).toBe(factory.userdata()['data/factory.prop'])
    expect(r.record.text).toBe('written')
    expect(bars.every((bar, i) => i === 0 || bar.stage !== bars[i - 1]!.stage || bar.overall >= bars[i - 1]!.overall)).toBe(true)

    const nonce = '0123456789abcdef'
    const last = parseReport(unit.report(nonce) as string, nonce)
    expect(last).toMatchObject({ slot: 'b', trial: 0, seq: 2, mac: macHash(nonce, mac) })
  })
})

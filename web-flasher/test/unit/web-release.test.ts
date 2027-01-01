import { describe, expect, test } from 'vitest'
import { plan } from '../../src/core/plan'
import { offer } from '../../src/core/release'
import { fit, ramImage, release, TEST_KEY } from '../../testkit/web-release'

const rules = { ...plan, releaseKeys: [TEST_KEY] }
const refused = (bundled: ReturnType<typeof release>, words: string): void => {
  const found = offer(rules, bundled)
  expect(found.kind).toBe('refused')
  expect(found.kind === 'refused' ? found.text : '').toContain(words)
}

describe('the release that the image comes from', () => {
  test('a test release opens with a test key', () => {
    expect(offer(rules, release())).toMatchObject({ kind: 'ready', name: '0.0-test' })
  })

  test('the production list of keys offers nothing, whatever is bundled', () => {
    expect(plan.releaseKeys).toEqual([])
    expect(offer(plan, release())).toEqual({ kind: 'none' })
    expect(offer(rules, null)).toEqual({ kind: 'none' })
  })

  test('other signatures and other contents are refused', () => {
    refused(release({ seed: new Uint8Array(32).fill(9) }), 'not signed')
    const changed = release()
    changed.json = changed.json.replace('0.0-test', '0.1-test')
    refused(changed, 'not signed')
    refused(release({ document: (d) => (d.product = 'other') }), 'another product')
    refused(release({ document: (d) => (d.serial = 0) }), 'older')
    refused(release({ document: (d) => (d.version = 2) }), 'another version')
    refused(release({ document: (d) => (d.extra = 1) }), 'another format')
    refused(release({ document: (d) => (d.files as unknown[]).pop() }), 'every file')
    refused(release({ document: (d) => ((d.files as { bytes: number }[])[0]!.bytes += 1) }), 'another size')
    refused(release({ document: (d) => ((d.checked as { system: string }).system = 'a'.repeat(64)) }), 'other files')
  })

  test('the image has to pass the checks of the loader', () => {
    refused(release({ image: fit([3]) }), 'anti-rollback version 2')
    const swapped = release()
    swapped.ramUboot = release({ image: fit([2]) }).ramUboot
    refused(swapped, 'another size')
    const other = ramImage()
    other[other.length - 1]! ^= 1
    const changed = release()
    changed.ramUboot = release({ image: other }).ramUboot
    refused(changed, 'SHA-256')
  })
})

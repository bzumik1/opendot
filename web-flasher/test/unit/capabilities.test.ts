import { describe, expect, test } from 'vitest'
import { contactWay, detect, type NavigatorLike } from '../../src/host/capabilities'

const agents = {
  chromeMac: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36',
  edgeWindows: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0',
  chromeLinux: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36',
  safariMac: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15',
  firefox: 'Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0',
  iphoneChrome: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/140.0.0.0 Mobile/15E148 Safari/604.1',
  ipadDesktop: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15',
  androidChrome: 'Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36',
}

const chromium = (userAgent: string, platform: string): NavigatorLike => ({ userAgent, platform, usb: {}, serial: {}, bluetooth: {}, maxTouchPoints: 0 })

describe('capabilities', () => {
  test.each([
    ['Chrome on a Mac', agents.chromeMac, 'MacIntel', 'mac'],
    ['Edge on Windows', agents.edgeWindows, 'Win32', 'windows'],
    ['Chrome on Linux', agents.chromeLinux, 'Linux x86_64', 'linux'],
  ] as const)('%s goes direct', (_, agent, platform, system) => {
    const found = detect({ navigator: chromium(agent, platform), isSecureContext: true, showDirectoryPicker: () => {} })
    expect(found).toMatchObject({ direct: true, browser: 'chromium', mobile: false, system, folder: true, missing: [] })
  })

  test('Chrome without folder access is still direct, with downloads', () => {
    const found = detect({ navigator: chromium(agents.chromeMac, 'MacIntel'), isSecureContext: true })
    expect(found.direct).toBe(true)
    expect(found.folder).toBe(false)
    expect(found.missing).toEqual(['folder access'])
  })

  test('Safari on a Mac needs the companion', () => {
    const found = detect({ navigator: { userAgent: agents.safariMac, platform: 'MacIntel', maxTouchPoints: 0 }, isSecureContext: true })
    expect(found).toMatchObject({ direct: false, browser: 'safari', mobile: false, usb: false, serial: false, bluetooth: false })
    expect(found.missing).toEqual(expect.arrayContaining(['WebUSB', 'Web Serial', 'Web Bluetooth', 'folder access']))
  })

  test('Firefox needs the companion', () => {
    const found = detect({ navigator: { userAgent: agents.firefox, platform: 'Linux x86_64' }, isSecureContext: true })
    expect(found).toMatchObject({ direct: false, browser: 'firefox', system: 'linux' })
    expect(found.missing).toContain('WebUSB')
  })

  test('every browser on an iPhone is Safari and mobile', () => {
    const found = detect({ navigator: { userAgent: agents.iphoneChrome, platform: 'iPhone', maxTouchPoints: 5 }, isSecureContext: true })
    expect(found).toMatchObject({ direct: false, browser: 'safari', mobile: true })
    expect(found.missing).toContain('a desktop computer')
  })

  test('an iPad that looks like a Mac is mobile', () => {
    const found = detect({
      navigator: { userAgent: agents.ipadDesktop, platform: 'MacIntel', maxTouchPoints: 5, usb: {}, serial: {}, bluetooth: {} },
      isSecureContext: true,
    })
    expect(found.mobile).toBe(true)
    expect(found.direct).toBe(false)
  })

  test('Android is mobile even when Chrome has the interfaces', () => {
    const found = detect({
      navigator: { userAgent: agents.androidChrome, platform: 'Linux armv81', usb: {}, serial: undefined, bluetooth: {}, userAgentData: { mobile: true } },
      isSecureContext: true,
    })
    expect(found).toMatchObject({ direct: false, mobile: true, browser: 'chromium', serial: false })
    expect(found.missing).toEqual(expect.arrayContaining(['a desktop computer', 'Web Serial']))
  })

  test('an insecure page has nothing, even if the objects exist', () => {
    const found = detect({ navigator: chromium(agents.chromeMac, 'MacIntel'), isSecureContext: false, showDirectoryPicker: () => {} })
    expect(found).toMatchObject({ secure: false, direct: false, usb: false, serial: false, bluetooth: false, folder: false })
    expect(found.missing[0]).toContain('secure page')
  })

  test('Brave with the interfaces switched off needs the companion', () => {
    const found = detect({
      navigator: { userAgent: agents.chromeMac, platform: 'MacIntel', usb: undefined, serial: undefined, bluetooth: undefined },
      isSecureContext: true,
      showDirectoryPicker: () => {},
    })
    expect(found).toMatchObject({ direct: false, browser: 'chromium', folder: true })
    expect(found.missing).toEqual(['WebUSB', 'Web Serial', 'Web Bluetooth'])
  })

  test('a Chrome without Bluetooth is still direct', () => {
    const found = detect({
      navigator: { userAgent: agents.chromeLinux, platform: 'Linux x86_64', usb: {}, serial: {} },
      isSecureContext: true,
      showDirectoryPicker: () => {},
    })
    expect(found.direct).toBe(true)
    expect(found.bluetooth).toBe(false)
    expect(found.missing).toEqual(['Web Bluetooth'])
  })

  test('an unknown browser is other', () => {
    expect(detect({ navigator: { userAgent: 'Lynx/2.9', platform: 'Plan9' }, isSecureContext: true })).toMatchObject({ browser: 'other', system: 'other', direct: false })
  })

  test('the way to the first contact follows the browser and needs serial access', () => {
    const way = (userAgent: string, over: NavigatorLike = {}, secure = true): string | null =>
      contactWay(detect({ navigator: { userAgent, platform: 'Linux x86_64', serial: {}, ...over }, isSecureContext: secure }))
    const firefox151 = agents.firefox.replace(/140/g, '151')
    expect(way(firefox151)).toBe('countin')
    expect(way(agents.chromeLinux)).toBe('dialog')
    expect(way(firefox151, { serial: undefined })).toBeNull()
    expect(way(agents.safariMac, { serial: undefined, platform: 'MacIntel' })).toBeNull()
    expect(way(agents.androidChrome, { userAgentData: { mobile: true } })).toBeNull()
    expect(way(agents.iphoneChrome, { platform: 'iPhone' })).toBeNull()
    expect(way(agents.chromeLinux, {}, false)).toBeNull()
  })
})

import type { Way } from '../core/contact'
import type { Capabilities } from './types'

export interface NavigatorLike {
  userAgent?: string
  platform?: string
  maxTouchPoints?: number
  userAgentData?: { mobile?: boolean; platform?: string }
  usb?: unknown
  serial?: unknown
  bluetooth?: unknown
}

export interface Environment {
  navigator: NavigatorLike
  isSecureContext: boolean
  showDirectoryPicker?: unknown
}

const system = (nav: NavigatorLike): Capabilities['system'] => {
  const text = `${nav.userAgentData?.platform ?? ''} ${nav.platform ?? ''} ${nav.userAgent ?? ''}`
  if (/Android/i.test(text)) return 'other'
  if (/iPhone|iPad|iPod/i.test(text)) return 'other'
  if (/Win/i.test(text)) return 'windows'
  if (/Mac/i.test(text)) return 'mac'
  if (/Linux|X11|CrOS/i.test(text)) return 'linux'
  return 'other'
}

const isIos = (nav: NavigatorLike): boolean => {
  const agent = nav.userAgent ?? ''
  if (/iPhone|iPad|iPod/i.test(agent)) return true
  return /Macintosh/i.test(agent) && (nav.maxTouchPoints ?? 0) > 1
}

const browser = (nav: NavigatorLike, ios: boolean): Capabilities['browser'] => {
  if (ios) return 'safari'
  const agent = nav.userAgent ?? ''
  if (/Firefox\//i.test(agent)) return 'firefox'
  if (/Chrome\/|Chromium\/|CriOS|Edg\/|OPR\//i.test(agent)) return 'chromium'
  if (/Safari\//i.test(agent)) return 'safari'
  return 'other'
}

export const detect = (env: Environment): Capabilities => {
  const nav = env.navigator
  const ios = isIos(nav)
  const mobile = ios || nav.userAgentData?.mobile === true || /Android|Mobile/i.test(nav.userAgent ?? '')
  const secure = env.isSecureContext === true
  const usb = secure && nav.usb !== undefined && nav.usb !== null
  const serial = secure && nav.serial !== undefined && nav.serial !== null
  const bluetooth = secure && nav.bluetooth !== undefined && nav.bluetooth !== null
  const folder = secure && typeof env.showDirectoryPicker === 'function'
  const missing: string[] = []
  if (!secure) missing.push('a secure page (https, or the companion on 127.0.0.1)')
  if (mobile) missing.push('a desktop computer')
  if (!usb) missing.push('WebUSB')
  if (!serial) missing.push('Web Serial')
  if (!bluetooth) missing.push('Web Bluetooth')
  if (!folder) missing.push('folder access')
  return {
    secure,
    usb,
    serial,
    bluetooth,
    folder,
    mobile,
    system: mobile ? 'other' : system(nav),
    browser: browser(nav, ios),
    direct: secure && !mobile && usb && serial,
    missing,
  }
}

export const contactWay = (found: Capabilities): Way | null => {
  if (!found.secure || found.mobile || !found.serial) return null
  return found.browser === 'firefox' ? 'countin' : 'dialog'
}

export const environment = (): Environment => ({
  navigator: globalThis.navigator as unknown as NavigatorLike,
  isSecureContext: globalThis.isSecureContext === true,
  showDirectoryPicker: (globalThis as { showDirectoryPicker?: unknown }).showDirectoryPicker,
})

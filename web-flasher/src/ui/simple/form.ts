import type { Key } from '../lang'

export const DEMO_WIFI = { ssid: 'OpenDot demo', password: 'demo password' }

export const ssidError = (ssid: string): Key | null => {
  const bytes = new TextEncoder().encode(ssid).length
  if (bytes === 0) return 'install.errors.ssidEmpty'
  return bytes > 32 ? 'install.errors.ssidLong' : null
}

export const passwordError = (password: string): Key | null => {
  if (!/^[\x20-\x7e]*$/.test(password)) return 'install.errors.passwordChars'
  if (password.length < 8) return 'install.errors.passwordShort'
  return password.length > 63 ? 'install.errors.passwordLong' : null
}

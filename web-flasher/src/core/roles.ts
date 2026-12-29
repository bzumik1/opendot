import { PACKAGE_FILES, UBOOTS, versionOk } from './package'
import { capacity, plan } from './plan'
import { Stop } from './stop'

export const PUBLIC = ['approver.pub', 'controller.pub', 'install.pub', 'control.pub'] as const
export const OPTIONAL: Record<string, number> = { 'ha-ca.pem': 65536, 'satellite.args': 4096 }

export const placeOf = (role: string): { path: string; limit: number } => {
  if (role === 'flasher') return { path: 'flasher.itb', limit: plan.limits.maxFit }
  if (UBOOTS.includes(role)) return { path: `package/${role}`, limit: capacity('uboot_a') }
  if (role === 'approved') return { path: 'package/approved', limit: 16384 }
  if (role === 'package/SHA256SUMS') return { path: role, limit: 1048576 }
  const [kind, first, second, more] = role.split('/')
  if (kind === 'package' && first && second && more === undefined && versionOk(first) && PACKAGE_FILES.includes(second)) {
    return { path: role, limit: capacity('system_a') }
  }
  if (kind === 'public' && first && second === undefined && (PUBLIC as readonly string[]).includes(first)) return { path: `keys/${role}`, limit: 256 }
  if (kind === 'stage' && first && second === undefined && Object.hasOwn(OPTIONAL, first)) return { path: `keys/${role}`, limit: OPTIONAL[first] as number }
  throw new Stop('E_ARGS', 'This file has no place in a session.')
}

export const sized = (role: string, size: number): { path: string; limit: number } => {
  const place = placeOf(role)
  if (size > place.limit || size === 0) throw new Stop('E_SIZE', `${role} has an unexpected size.`)
  return place
}

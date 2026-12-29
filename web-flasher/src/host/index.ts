import { Stop } from '../core/stop'
import { openDownloadSession, openFolderSession, type BrowserEnvironment } from './browser'
import { detect, environment } from './capabilities'
import { givenLanguage, takeCode } from './fragment'
import { refuseFrame } from './frame'
import { idbKeep } from './mirror'
import type { Hosts } from './types'

const browserEnvironment = (): BrowserEnvironment => {
  const global = globalThis as unknown as BrowserEnvironment
  return {
    navigator: global.navigator,
    document: global.document,
    URL: global.URL,
    addEventListener: globalThis.addEventListener.bind(globalThis),
    removeEventListener: globalThis.removeEventListener.bind(globalThis),
    showDirectoryPicker: (globalThis as { showDirectoryPicker?: BrowserEnvironment['showDirectoryPicker'] }).showDirectoryPicker?.bind(globalThis),
    keep: typeof indexedDB === 'undefined' ? null : idbKeep(indexedDB),
  }
}

let fragment: string | null | undefined

const code = (): string | null => {
  if (fragment === undefined) fragment = typeof window === 'undefined' ? null : takeCode(window)
  return fragment
}

export const startLanguage = typeof window === 'undefined' ? null : givenLanguage(window.location)

if (typeof window !== 'undefined') {
  refuseFrame(window)
  if (__TARGET__ === 'companion') code()
  else takeCode(window)
}

export const hosts: Hosts = {
  capabilities: () => detect(environment()),
  companionCode: () => (__TARGET__ === 'companion' ? code() : null),
  served: __TARGET__ === 'companion',
  openFolder: () => openFolderSession(browserEnvironment()),
  openDownloads: (files) => openDownloadSession(browserEnvironment(), files),
  openCompanion: async (given) => {
    if (__TARGET__ !== 'companion') throw new Stop('E_COMPANION', 'This copy of the flasher is not served by the companion.')
    fragment = null
    const { openCompanionFromPage } = await import('./companion')
    return openCompanionFromPage(given)
  },
}

export type { Capabilities, Hosts, Session } from './types'

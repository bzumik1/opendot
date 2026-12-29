import type { Client } from '../core/backend'

export interface Capabilities {
  secure: boolean
  usb: boolean
  serial: boolean
  bluetooth: boolean
  folder: boolean
  mobile: boolean
  system: 'mac' | 'windows' | 'linux' | 'other'
  browser: 'chromium' | 'safari' | 'firefox' | 'other'
  direct: boolean
  missing: string[]
}

export type LostReason = 'taken' | 'gone'

export interface Session {
  client: Client
  storage: 'folder' | 'downloads' | 'companion'
  chooseSecond: (() => Promise<void>) | null
  confirmFiles: ((files: Iterable<File>) => Promise<{ accepted: number; refused: string[] }>) | null
  saveJournal: (() => void) | null
  offerAgain: (() => void) | null
  lost: ((listener: (text: string, reason: LostReason) => void) => void) | null
  close(): Promise<void>
}

export interface Hosts {
  capabilities(): Capabilities
  companionCode(): string | null
  served: boolean
  openFolder(): Promise<Session>
  openDownloads(files: Iterable<File>): Promise<Session>
  openCompanion(code: string): Promise<Session>
}

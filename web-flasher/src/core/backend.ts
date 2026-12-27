import type { First } from './bl2'
import type { KeyMode } from './journal'
import type { Port } from './od1'
import type { UsbPipe } from './fastboot'
import type { Source, Store } from './store'

export interface Busy {
  label: string
  done: number
  total: number
  danger: boolean
}

export interface Snapshot {
  version: 1
  host: 'browser' | 'companion'
  folder: string
  second: string | null
  nonce: string
  at: string
  mode: 'forward' | 'rollback'
  position: number
  rollback: 'write' | 'leave' | 'check' | 'done' | null
  started: boolean
  canRollback: boolean
  canGoBack: boolean
  link: 'none' | 'fastboot' | 'serial'
  busy: Busy | null
  error: { code: string; text: string } | null
  log: string[]
  verified: string[]
  seq: number | null
  flasher: boolean
  versions: string[]
  approved: boolean
  uboots: string[]
  pair: boolean
  releases: { a: string; b: string } | null
  keys: { mode: KeyMode; devicePub: string | null } | null
  keyFiles: string[]
  helper: string[]
  unconfirmed: string[]
  mirror: 'none' | 'kept' | 'lost'
  kept: boolean
  first: First | null
  barred: boolean
  stamped: { label: string; sequence: number } | 'reported' | null
  seen: 'none' | 'fastboot' | 'serial' | null
  demo: Demo | null
}

export type Scenario = 'ready' | 'stamped' | 'copy-b-first'
export type Trouble = 'cut' | 'flip' | 'copy-b'

export interface Demo {
  scenario: Scenario
  trouble: Trouble | null
  mac: string
  published: { a: string; b: string }
}

export type Play = { do: 'files' } | { do: 'answer' } | { do: 'trouble'; trouble: Trouble | null } | { do: 'restart'; scenario: Scenario }

export interface StepInput {
  confirm?: string[]
  report?: string
  cut?: boolean
  phrase?: string
  versionA?: string
  versionB?: string
  ubootSha?: string
  ubootShaA?: string
  ubootShaB?: string
  mac?: string
  name?: string
  approver?: string
  off?: boolean
}

export type Action =
  | { type: 'link'; link: 'fastboot' | 'serial' }
  | { type: 'unlink' }
  | { type: 'boot' }
  | { type: 'step'; at: string; input: StepInput }
  | { type: 'keys'; at: string; mode: KeyMode; phrase?: string }
  | { type: 'back'; at: string }
  | { type: 'rollback'; at: string; input: StepInput }
  | { type: 'reveal' }
  | { type: 'decline'; at: string; phrase: string }
  | { type: 'demo'; play: Play }

export interface Backend {
  snapshot(): Snapshot
  subscribe(listener: () => void): () => void
  act(action: Action): Promise<string | null>
  putFile(role: string, source: Source): Promise<void>
}

export interface Client extends Backend {
  readonly wifi: ((ssid: string, password: string, onState: (state: string) => void) => Promise<void>) | null
}

export interface Host {
  kind: 'browser' | 'companion'
  store: Store
  second: Store | null
  openSerial(): Promise<Port>
  openUsb(): Promise<UsbPipe>
  unconfirmed(): string[]
  seal?(): boolean
  kept?(): boolean
}

import type { First } from './bl2'
import type { Contact } from './contact'
import type { Chosen } from './gate'
import type { KeyMode } from './journal'
import type { Port } from './od1'
import type { UsbPipe } from './fastboot'
import type { Source, Store } from './store'
import type { Stage as UsbStage } from './web/parts'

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
  simple?: Simple | null
  language?: string | null
}

export type Screen = 'check' | 'plug' | 'working' | 'backup' | 'second' | 'install' | 'done' | 'restore' | 'restored' | 'stopped'
export type Stage = 1 | 2 | 3 | 4
export type ReleaseState = 'none' | 'loading' | 'ready' | 'refused'
export type PlugWhy = 'connect' | 'backed-up' | 'checked' | 'start' | 'again' | 'restore'
export type PlugPhase = 'unplug' | 'wait' | 'replug' | 'found'
export type WorkPart =
  | 'loader'
  | 'flasher'
  | 'reading'
  | 'reading-again'
  | 'identify'
  | 'way-back'
  | 'copying'
  | 'preparing'
  | 'settings'
  | 'system'
  | 'verify'
  | 'dry-run'
  | 'boot-files'
  | 'closing'
  | 'starting'
  | 'restoring'
  | 'stored-copy'
  | 'saved-file'
  | 'comparing'
export type Copied = 'none' | 'done' | 'declined' | 'lost'
export type ProblemKind = 'retry' | 'plug' | 'help' | 'restore'

export interface WebPart {
  contact: Contact | null
  allow: UsbStage | null
  file: 'save' | 'show' | null
  written: boolean
  installed: boolean
}

export interface Simple {
  screen: Screen
  stage: Stage
  rev: number
  release: { state: ReleaseState; name: string | null; done: number; total: number }
  plug: null | { why: PlugWhy; phase: PlugPhase; seconds: number }
  work: null | { part: WorkPart; done: number; total: number; overall: number; writing: boolean }
  disks: { id: string; name: string; free: number }[]
  copied: Copied
  problem: null | { code: string; kind: ProblemKind; checks: string[]; interrupted: boolean }
  result: null | { started: boolean; reserve: 'checked' | 'unknown' | 'waiting'; name: string }
  canRestore: boolean
  untouched: boolean
  restoring: boolean
  recovery: boolean
  resumed: boolean
  details: string[]
  web?: WebPart | null
}

export type SimpleDo =
  | { go: 'check'; confirm: string[] }
  | { go: 'unplugged'; sure?: true }
  | { go: 'backup' }
  | { go: 'second'; disk: string }
  | { go: 'second-skip' }
  | { go: 'allow' }
  | { go: 'save' }
  | { go: 'show'; file: Chosen }
  | { go: 'install'; ssid: string; password: string }
  | { go: 'restore-ask' }
  | { go: 'restore'; sure: true }
  | { go: 'restore-cancel' }
  | { go: 'retry' }
  | { go: 'expert' }
  | { go: 'home' }

export type Scenario = 'ready' | 'stamped' | 'copy-b-first'
export type Trouble = 'cut' | 'flip' | 'copy-b'

export type Fault = 'none' | 'missed-window' | 'cable' | 'power-cut' | 'other-firmware' | 'no-start'

export interface Demo {
  scenario: Scenario
  trouble: Trouble | null
  mac: string
  published: { a: string; b: string }
}

export type Play = { do: 'files' } | { do: 'answer' } | { do: 'trouble'; trouble: Trouble | null } | { do: 'restart'; scenario: Scenario; fault?: Fault; speed?: number }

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
  | { type: 'simple'; rev: number; do: SimpleDo }
  | { type: 'language'; code: string }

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

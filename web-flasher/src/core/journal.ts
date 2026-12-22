import { nonce, text, utf8 } from './bytes'
import type { SlotRecord } from './record'
import type { Build } from './package'
import { plan, type Slot } from './plan'
import { load, save, type Digest, type Store } from './store'
import { Stop } from './stop'

export type KeyMode = 'import' | 'no-updates' | 'generate'

export interface FileEntry extends Digest {
  path: string
  fit?: string
}

export interface Part {
  mtd: number
  index: number
  offset: number
  length: number
  bytes: number
  sha256: string
  ecc: number[]
  boot: string
}

export interface Manifest {
  version: 1
  mtds: { index: number; size: number; erase: number; write: number; oob: number; name: string }[]
  parts: Part[]
  complete: boolean
}

export interface ReportEntry {
  step: string
  boot: string
  slot: Slot
  seq: number
  fit: string | null
  mac: string
}

export interface Journal {
  version: 1
  nonce: string
  position: number
  started: boolean
  mode: 'forward' | 'rollback'
  rollback: 'write' | 'leave' | 'check' | 'done' | null
  resume: number | null
  verified: string[]
  reports: ReportEntry[]
  files: Record<string, FileEntry>
  volumes: Record<string, string>
  records: Record<string, SlotRecord>
  seq: number | null
  idmePeb: number | null
  attached: boolean
  copy: 'done' | 'declined' | null
  package: { a: Build; b: Build; uboot: Digest } | null
  keys: { mode: KeyMode; devicePub: string | null; stage: { name: string; bytes: number; sha256: string }[] } | null
  presave: { bytes: number; sha256: string; boot: string; ota: boolean } | null
  provision: 'no' | 'started' | 'done'
}

export const newJournal = (): Journal => ({
  version: 1,
  nonce: nonce(),
  position: 0,
  started: false,
  mode: 'forward',
  rollback: null,
  resume: null,
  verified: [],
  reports: [],
  files: {},
  volumes: {},
  records: {},
  seq: null,
  idmePeb: null,
  attached: false,
  copy: null,
  package: null,
  keys: null,
  presave: null,
  provision: 'no',
})

export const readJournal = async (store: Store): Promise<Journal | null> => {
  if (!(await store.open('session.json'))) return null
  let value: Partial<Journal>
  try {
    value = JSON.parse(text(await load(store, 'session.json', 1048576))) as Partial<Journal>
  } catch {
    throw new Stop('E_SESSION', 'session.json in this folder is damaged.')
  }
  const position = value.position
  if (
    value.version !== 1 || typeof position !== 'number' || !Number.isInteger(position) || position < 0 ||
    position >= plan.forward.length || !/^[0-9a-f]{16}$/.test(value.nonce ?? '')
  ) {
    throw new Stop('E_SESSION', 'session.json in this folder belongs to another version.')
  }
  return { ...newJournal(), ...value } as Journal
}

export const writeJournal = (store: Store, journal: Journal): Promise<void> =>
  save(store, 'session.json', utf8(`${JSON.stringify(journal, null, 2)}\n`))

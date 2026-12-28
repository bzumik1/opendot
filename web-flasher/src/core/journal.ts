import type { First } from './bl2'
import { nonce, text, utf8 } from './bytes'
import type { SlotRecord } from './record'
import type { Build, Uboot } from './package'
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
  revision: number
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
  package: ({ a: Build; b: Build } & Uboot) | null
  keys: { mode: KeyMode; devicePub: string | null; stage: { name: string; bytes: number; sha256: string }[] } | null
  presave: { bytes: number; sha256: string; boot: string; ota: boolean } | null
  provision: 'no' | 'started' | 'done'
  first: First | null
  barred: boolean
}

export const newJournal = (): Journal => ({
  version: 1,
  revision: 0,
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
  first: null,
  barred: false,
})

const table = (value: unknown): boolean => typeof value === 'object' && value !== null && !Array.isArray(value)

const digest = (value: unknown): boolean => typeof value === 'string' && /^[0-9a-f]{64}$/.test(value)

const reported = (journal: Journal): boolean =>
  plan.forward.slice(0, journal.position).every((step) => step.kind !== 'report' || journal.reports.some((entry) => entry.step === step.id))

const oneUboot = ({ package: chosen }: Journal): boolean =>
  chosen === null || (chosen.pair === null
    ? table(chosen.uboot) && digest(chosen.uboot.sha256)
    : chosen.uboot === null && table(chosen.pair) && [chosen.pair.a, chosen.pair.b].every((half) => table(half) && digest(half.sha256) && digest(half.id)))

const sound = (journal: Journal): boolean =>
  Number.isSafeInteger(journal.revision) && journal.revision >= 0 &&
  typeof journal.started === 'boolean' && typeof journal.attached === 'boolean' && typeof journal.barred === 'boolean' &&
  ['forward', 'rollback'].includes(journal.mode) && [null, 'write', 'leave', 'check', 'done'].includes(journal.rollback) &&
  ['no', 'started', 'done'].includes(journal.provision) && [null, 'a', 'b', 'unclear'].includes(journal.first) && [null, 'done', 'declined'].includes(journal.copy) &&
  Array.isArray(journal.verified) && journal.verified.every((line) => typeof line === 'string') &&
  Array.isArray(journal.reports) && journal.reports.every((entry) => table(entry) && typeof entry.boot === 'string') &&
  table(journal.files) && Object.values(journal.files).every((file) => table(file) && typeof file.path === 'string' && digest(file.sha256)) &&
  table(journal.volumes) && table(journal.records) &&
  [journal.seq, journal.idmePeb, journal.resume].every((value) => value === null || (Number.isSafeInteger(value) && value >= 0)) &&
  (journal.resume === null || journal.resume < plan.forward.length) &&
  [journal.package, journal.keys, journal.presave].every((value) => value === null || table(value)) &&
  oneUboot(journal) && reported(journal) && (!journal.attached || (digest(journal.volumes.idme_nand) && journal.idmePeb !== null))

export const checkJournal = (value: Partial<Journal> | null): Journal => {
  const position = value?.position
  if (
    value?.version !== 1 || typeof position !== 'number' || !Number.isInteger(position) || position < 0 ||
    position >= plan.forward.length || !/^[0-9a-f]{16}$/.test(value.nonce ?? '')
  ) {
    throw new Stop('E_SESSION', 'session.json in this folder belongs to another version.')
  }
  const journal = { ...newJournal(), ...value } as Journal
  if (table(journal.package)) journal.package = { pair: null, uboot: null, ...journal.package } as Journal['package']
  if (!sound(journal)) throw new Stop('E_SESSION', 'session.json in this folder is damaged.')
  return journal
}

export const readJournal = async (store: Store): Promise<Journal | null> => {
  if (await store.open('simple.json')) {
    throw new Stop('E_SESSION', 'This folder belongs to the simple installation. Open it with the program.')
  }
  if (!(await store.open('session.json'))) return null
  let value: Partial<Journal> | null
  try {
    value = JSON.parse(text(await load(store, 'session.json', 1048576))) as Partial<Journal> | null
  } catch {
    throw new Stop('E_SESSION', 'session.json in this folder is damaged.')
  }
  return checkJournal(value)
}

export const writeJournal = (store: Store, journal: Journal): Promise<void> =>
  save(store, 'session.json', utf8(`${JSON.stringify(journal, null, 2)}\n`))

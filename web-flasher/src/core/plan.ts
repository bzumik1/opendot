import raw from '../../shared/plan.json'

export type Slot = 'a' | 'b'

export interface Expect {
  slot: Slot
  trial: 0 | 1
  seq: number
  reasons: string[]
  fit: 'old_a' | 'new_a' | 'new_b'
  fitRequired: boolean
}

export type StepKind =
  | 'confirm' | 'report' | 'backup' | 'extract' | 'copy' | 'package' | 'keys' | 'attach'
  | 'presave' | 'provision' | 'write' | 'leave' | 'dryrun' | 'finish'

export interface Step {
  id: string
  stage: number
  kind: StepKind
  title: string
  confirm?: string[]
  expect?: Expect
  cold?: boolean
  afterTrial?: boolean
  command?: 'try-b-helper' | 'try-a'
  all?: boolean
  volume?: string
  file?: string
}

export interface RecordSpec {
  offset: number
  active: Slot
  a: 'old' | 'new' | null
  b: 'old' | 'new' | null
}

export interface Plan {
  version: number
  limits: {
    lineBytes: number
    shellLineBytes: number
    putChunk: number
    getChunk: number
    nandChunk: number
    retries: number
    leb: number
    peb: number
    page: number
    oob: number
    maxFit: number
    maxBootFit: number
  }
  device: {
    fastboot: { vendor: number; product: number }
    serial: { vendor: number; product: number }
    gate: Record<'product' | 'opendot-build' | 'opendot-el', string>
    mtdCount: number
    ubiMtd: number
  }
  flasherFits: string[]
  flashTools: string[]
  rebootTools: string[]
  knownUboot: string[]
  antiRollbackVersion: number
  volumes: { name: string; id: number; lebs: number }[]
  writable: string[]
  records: Record<string, RecordSpec>
  forward: Step[]
  rollback: { step: string; file: string }[]
}

export const plan = raw as unknown as Plan

export const LEB = plan.limits.leb

export const capacity = (volume: string): number => {
  const found = plan.volumes.find((entry) => entry.name === volume)
  if (!found) throw new Error(`no volume ${volume}`)
  return found.lebs * LEB
}

export const stepIndex = (id: string): number => {
  const index = plan.forward.findIndex((step) => step.id === id)
  if (index < 0) throw new Error(`no step ${id}`)
  return index
}

export const provisionIndex = stepIndex('provision')
export const firstAttach = stepIndex('attach-1')

export interface Expected {
  volumes: Record<string, string>
  records: string[]
  cacheOpen: boolean
}

export const expectedAt = (position: number): Expected => {
  const volumes: Record<string, string> = {}
  for (const name of plan.writable) if (name !== 'cache') volumes[name] = `old/${name}`
  let record = 'old/cache'
  let cacheOpen = false
  const records: string[] = []
  plan.forward.slice(0, position + 1).forEach((step, index) => {
    if (step.kind !== 'write' || !step.volume || !step.file) return
    const current = index === position
    if (step.volume === 'cache') {
      if (current) {
        records.push(record)
        cacheOpen = true
      }
      record = step.file
      return
    }
    if (step.volume.startsWith('system_')) delete volumes[step.volume.replace('system_', 'boot_')]
    if (current) delete volumes[step.volume]
    else volumes[step.volume] = step.file
  })
  records.push(record)
  return { volumes, records, cacheOpen }
}

export const rollbackOrder = (named: Slot): { step: string; file: string }[] => {
  const spare = named === 'a' ? 'b' : 'a'
  return plan.rollback.map(({ step, file }) => ({
    step: step.replace('SPARE', spare).replace('NAMED', named),
    file: file.replace('SPARE', spare).replace('NAMED', named),
  }))
}

export const LEFT = 'NOT RESTORED userdata/opendot, the Echo has no first backup any more and its settings differ from the saved ones'

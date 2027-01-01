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
  | 'presave' | 'provision' | 'write' | 'write-pair' | 'verify-pair' | 'leave' | 'dryrun' | 'finish'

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
  usb: {
    serial: string
    loader: { vendorId: number; productId: number }
    installer: { vendorId: number; productId: number }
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
  releaseKeys: string[]
  releaseSerial: number
  known: {
    partitions: { name: string; bytes: number }[]
    bl2Prefix: string
    firmware: { tee: string; scp: string; mcupm: string }
  }
  volumes: { name: string; id: number; lebs: number }[]
  writable: string[]
  records: Record<string, RecordSpec>
  forward: Step[]
  pair: Record<string, Pick<Step, 'kind' | 'title'>>
  rollback: { step: string; file: string }[]
}

export const plan = raw as unknown as Plan

export const LEB = plan.limits.leb

export const capacity = (volume: string): number => {
  const found = plan.volumes.find((entry) => entry.name === volume)
  if (!found) throw new Error(`no volume ${volume}`)
  return found.lebs * LEB
}

export const stepAt = (position: number, pair: boolean): Step => {
  const step = plan.forward[position] as Step
  const other = pair && Object.hasOwn(plan.pair, step.id) ? plan.pair[step.id] : undefined
  return other ? { id: step.id, stage: step.stage, ...other } : step
}

export const stepsFor = (pair: boolean): Step[] => plan.forward.map((_, position) => stepAt(position, pair))

export const writesOf = (step: Step): string[] =>
  step.kind === 'write-pair' ? ['uboot_a', 'uboot_b'] : step.kind === 'write' && step.volume ? [step.volume] : []

export const handlesUboot = (step: Step): boolean =>
  step.kind === 'write-pair' || step.kind === 'verify-pair' || (step.volume?.startsWith('uboot_') ?? false)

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

export const expectedAt = (position: number, pair: boolean): Expected => {
  const volumes: Record<string, string> = {}
  for (const name of plan.writable) if (name !== 'cache') volumes[name] = `old/${name}`
  let record = 'old/cache'
  let cacheOpen = false
  const records: string[] = []
  stepsFor(pair).slice(0, position + 1).forEach((step, index) => {
    const current = index === position
    if (step.kind === 'write-pair') {
      for (const volume of writesOf(step)) {
        if (current) delete volumes[volume]
        else volumes[volume] = `new/${volume}`
      }
      return
    }
    if (step.kind !== 'write' || !step.volume || !step.file) return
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

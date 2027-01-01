import type { Fault, PlugPhase, PlugWhy, ProblemKind, Simple, Stage, WorkPart } from '../../core/backend'
import type { Key } from '../lang'

export const POINTS = ['unit', 'cable', 'only', 'power', 'stay', 'loss'] as const

export const POINT_TEXT: Record<(typeof POINTS)[number], { title: Key; text: Key }> = {
  unit: { title: 'check.points.unit.title', text: 'check.points.unit.text' },
  cable: { title: 'check.points.cable.title', text: 'check.points.cable.text' },
  only: { title: 'check.points.only.title', text: 'check.points.only.text' },
  power: { title: 'check.points.power.title', text: 'check.points.power.text' },
  stay: { title: 'check.points.stay.title', text: 'check.points.stay.text' },
  loss: { title: 'check.points.loss.title', text: 'check.points.loss.text' },
}

export const STAGES: Record<Stage, Key> = { 1: 'flow.check', 2: 'flow.connect', 3: 'flow.backup', 4: 'flow.install' }

export const WHY: Record<PlugWhy, Key> = {
  connect: 'plug.why.connect',
  'backed-up': 'plug.why.backed-up',
  checked: 'plug.why.checked',
  start: 'plug.why.start',
  again: 'plug.why.again',
  restore: 'plug.why.restore',
}

export const PHASE: Record<PlugPhase, { title: Key; text: Key }> = {
  unplug: { title: 'plug.unplug.title', text: 'plug.unplug.text' },
  wait: { title: 'plug.wait.title', text: 'plug.wait.text' },
  replug: { title: 'plug.replug.title', text: 'plug.replug.text' },
  found: { title: 'plug.found.title', text: 'plug.found.text' },
}

export const PART: Record<WorkPart, Key> = {
  loader: 'work.part.loader',
  flasher: 'work.part.flasher',
  reading: 'work.part.reading',
  'reading-again': 'work.part.reading-again',
  identify: 'work.part.identify',
  'way-back': 'work.part.way-back',
  copying: 'work.part.copying',
  preparing: 'work.part.preparing',
  settings: 'work.part.settings',
  system: 'work.part.system',
  verify: 'work.part.verify',
  'dry-run': 'work.part.dry-run',
  'boot-files': 'work.part.boot-files',
  closing: 'work.part.closing',
  starting: 'work.part.starting',
  restoring: 'work.part.restoring',
}

export const wayBack = (simple: Simple): boolean => simple.restoring || simple.screen === 'restore' || simple.screen === 'restored'

export const workTitle = (restoring: boolean, stage: Stage): Key => {
  if (restoring) return 'work.title.restore'
  if (stage <= 2) return 'work.title.connect'
  return stage === 3 ? 'work.title.backup' : 'work.title.install'
}

export const KIND: Record<ProblemKind, { next: Key; button: Key }> = {
  retry: { next: 'stopped.retry.next', button: 'stopped.retry.button' },
  plug: { next: 'stopped.plug.next', button: 'stopped.plug.button' },
  help: { next: 'stopped.help.next', button: 'stopped.help.button' },
  restore: { next: 'stopped.restore.next', button: 'stopped.restore.button' },
}

export const CODES: Record<string, Key> = {
  E_RELEASE: 'stopped.codes.E_RELEASE',
  E_DISK: 'stopped.codes.E_DISK',
  E_BUSY: 'stopped.codes.E_BUSY',
  E_LINK: 'stopped.codes.E_LINK',
  E_TIMEOUT: 'stopped.codes.E_TIMEOUT',
  E_DEVICE: 'stopped.codes.E_DEVICE',
  E_BL2: 'stopped.codes.E_BL2',
  E_FASTBOOT: 'stopped.codes.E_FASTBOOT',
  E_POWER: 'stopped.codes.E_POWER',
  E_SILENT: 'stopped.codes.E_SILENT',
  E_HASH: 'stopped.codes.E_HASH',
  E_FILE: 'stopped.codes.E_FILE',
  E_COPY: 'stopped.codes.E_COPY',
  E_BACKUP: 'stopped.codes.E_BACKUP',
  E_FLASH: 'stopped.codes.E_FLASH',
  E_FLASHSTATE: 'stopped.codes.E_FLASHSTATE',
  E_KEYS: 'stopped.codes.E_KEYS',
  E_WIFI: 'stopped.codes.E_WIFI',
  E_SESSION: 'stopped.codes.E_SESSION',
  E_STATE: 'stopped.codes.E_STATE',
  E_UNEXPECTED: 'stopped.codes.E_UNEXPECTED',
}

export const codeKey = (code: string): Key => (Object.hasOwn(CODES, code) ? (CODES[code] as Key) : 'stopped.codes.unknown')

export const outcome = (result: Simple['result']): 'started' | 'unchecked' | 'waiting' | 'unverified' => {
  if (!result?.started) return 'unverified'
  return result.reserve === 'checked' ? 'started' : result.reserve === 'unknown' ? 'unchecked' : 'waiting'
}

export const announced = (simple: Simple): Key[] => {
  if (simple.screen === 'done') return [`done.${outcome(simple.result)}.title`, `done.${outcome(simple.result)}.text`]
  if (simple.screen === 'plug' && simple.plug) return [PHASE[simple.plug.phase].title, PHASE[simple.plug.phase].text, 'plug.usb']
  if (simple.screen !== 'stopped' || !simple.problem) return []
  const view = stopView(simple.problem, simple.restoring)
  const next = view.action && !view.cut ? (view.next ?? KIND[view.action].next) : null
  return [view.title, view.text, next].filter((key): key is Key => key !== null)
}

export const usesSerial = (simple: Simple): boolean => {
  if (simple.screen === 'done' || simple.screen === 'restored') return false
  if (simple.screen === 'stopped') return simple.problem?.code !== 'E_ADDRESS' && simple.problem?.code !== 'E_RETURN'
  return simple.work?.part !== 'starting'
}

export const FAULTS: Record<Fault, Key> = {
  none: 'demo.faults.none',
  'missed-window': 'demo.faults.missed-window',
  cable: 'demo.faults.cable',
  'power-cut': 'demo.faults.power-cut',
  'other-firmware': 'demo.faults.other-firmware',
  'no-start': 'demo.faults.no-start',
}

export type Entry = 'need' | 'unplug' | 'found' | 'closed' | 'back' | 'dead' | 'other' | 'unverified' | 'address' | 'return' | 'stop'

export interface Stop {
  title: Key
  text: Key | null
  next?: Key
  action: ProblemKind | null
  entry: Entry | null
  light: 'alarm' | 'idle'
  key: boolean
  cut: boolean
}

export const stopView = (problem: NonNullable<Simple['problem']>, restoring = false): Stop => {
  if (problem.code === 'E_ADDRESS') return { title: 'stopped.address.title', text: 'stopped.address.text', action: 'help', entry: 'address', light: 'idle', key: true, cut: false }
  if (problem.code === 'E_RETURN') {
    return { title: 'stopped.unconfirmed.title', text: 'stopped.unconfirmed.text', action: 'help', entry: 'return', light: 'alarm', key: false, cut: false }
  }
  if (problem.kind === 'plug' && problem.interrupted) {
    return { title: 'stopped.interrupted.title', text: 'stopped.interrupted.text', action: 'retry', entry: null, light: 'alarm', key: false, cut: true }
  }
  if (problem.code === 'E_BACKUP' && problem.checks.length > 0) {
    return { title: 'stopped.title', text: 'stopped.uncertain.text', next: 'stopped.uncertain.next', action: problem.kind, entry: null, light: 'alarm', key: false, cut: false }
  }
  const differs = problem.checks.length > 0
  return {
    title: restoring ? 'stopped.back' : 'stopped.title',
    text: differs ? 'stopped.differs' : codeKey(problem.code),
    action: problem.kind,
    entry: differs ? 'other' : problem.kind === 'help' ? 'stop' : null,
    light: 'alarm',
    key: false,
    cut: false,
  }
}

export interface Question {
  id: string
  q: Key
  a: Key
}

export const WEB_QUESTIONS: Question[] = [
  { id: 'need', q: 'web.questions.need.q', a: 'web.questions.need.a' },
  { id: 'changes', q: 'web.questions.changes.q', a: 'web.questions.changes.a' },
  { id: 'unplug', q: 'web.questions.unplug.q', a: 'web.questions.unplug.a' },
  { id: 'missing', q: 'web.questions.missing.q', a: 'web.questions.missing.a' },
  { id: 'closed', q: 'web.questions.closed.q', a: 'web.questions.closed.a' },
]

export const QUESTIONS: (Question & { id: Entry })[] = [
  { id: 'need', q: 'help.need.q', a: 'help.need.a' },
  { id: 'unplug', q: 'help.unplug.q', a: 'help.unplug.a' },
  { id: 'found', q: 'help.found.q', a: 'help.found.a' },
  { id: 'closed', q: 'help.closed.q', a: 'help.closed.a' },
  { id: 'back', q: 'help.back.q', a: 'help.back.a' },
  { id: 'dead', q: 'help.dead.q', a: 'help.dead.a' },
  { id: 'other', q: 'help.other.q', a: 'help.other.a' },
  { id: 'unverified', q: 'help.unverified.q', a: 'help.unverified.a' },
  { id: 'address', q: 'help.address.q', a: 'help.address.a' },
  { id: 'return', q: 'help.return.q', a: 'help.return.a' },
  { id: 'stop', q: 'help.stop.q', a: 'help.stop.a' },
]

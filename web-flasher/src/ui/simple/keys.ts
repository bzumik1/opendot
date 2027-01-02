import type { Fault, PlugPhase, PlugWhy, ProblemKind, Simple, Stage, WebPart, WorkPart } from '../../core/backend'
import { UNNAMED } from '../../core/ubi'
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

export const WEB_WHY: Record<PlugWhy, Key> = { ...WHY, 'backed-up': 'web.why.backed-up' }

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
  'stored-copy': 'work.part.stored-copy',
  'saved-file': 'work.part.saved-file',
  comparing: 'work.part.comparing',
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
  E_NOTE: 'stopped.codes.E_NOTE',
  E_STATE: 'stopped.codes.E_STATE',
  E_UNEXPECTED: 'stopped.codes.E_UNEXPECTED',
}

export const codeKey = (code: string): Key => (Object.hasOwn(CODES, code) ? (CODES[code] as Key) : 'stopped.codes.unknown')

export const refusedKey = (code: string, { web }: Simple): Key => {
  if (web && code === 'E_STATE') return 'web.behind'
  return code === 'E_FILE' && web?.file === 'show' ? 'show.wrong' : codeKey(code)
}

export const outcome = (result: Simple['result']): 'started' | 'unchecked' | 'waiting' | 'unverified' => {
  if (!result?.started) return 'unverified'
  return result.reserve === 'checked' ? 'started' : result.reserve === 'unknown' ? 'unchecked' : 'waiting'
}

export const announced = (simple: Simple): Key[] => {
  if (simple.screen === 'done') return [`done.${outcome(simple.result)}.title`, `done.${outcome(simple.result)}.text`]
  if (simple.screen === 'plug' && simple.plug) return [PHASE[simple.plug.phase].title, PHASE[simple.plug.phase].text, 'plug.usb']
  if (simple.screen !== 'stopped' || !simple.problem) return []
  if (simple.web) {
    const { title, reason, state } = endView(simple.problem, simple.web)
    return [title, reason, state]
  }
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

export type Entry = 'need' | 'unplug' | 'found' | 'closed' | 'back' | 'dead' | 'other' | 'unverified' | 'address' | 'return' | 'unnamed' | 'earlier' | 'stop'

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

const EARLIER: Record<string, Key> = { userdata: 'ended.reason.leftover', opendot: 'ended.reason.present' }

const earlierOf = (checks: string[]): Key | undefined => (checks.length === 1 ? EARLIER[checks[0] as string] : undefined)

export const stopView = (problem: NonNullable<Simple['problem']>, restoring = false): Stop => {
  if (problem.code === 'E_ADDRESS') return { title: 'stopped.address.title', text: 'stopped.address.text', action: 'help', entry: 'address', light: 'idle', key: true, cut: false }
  if (problem.code === 'E_RETURN') {
    return { title: 'stopped.unconfirmed.title', text: 'stopped.unconfirmed.text', action: 'help', entry: 'return', light: 'alarm', key: false, cut: false }
  }
  if (problem.kind === 'plug' && problem.interrupted) {
    return { title: 'stopped.interrupted.title', text: 'stopped.interrupted.text', action: 'retry', entry: null, light: 'alarm', key: false, cut: true }
  }
  if (problem.code === 'E_BACKUP' && problem.checks.includes(UNNAMED)) {
    return { title: 'stopped.title', text: 'stopped.unnamed.text', next: 'stopped.unnamed.next', action: 'help', entry: 'unnamed', light: 'alarm', key: false, cut: false }
  }
  if (problem.code === 'E_BACKUP' && problem.checks.length > 0) {
    return { title: 'stopped.title', text: 'stopped.uncertain.text', next: 'stopped.uncertain.next', action: problem.kind, entry: null, light: 'alarm', key: false, cut: false }
  }
  const earlier = restoring ? undefined : earlierOf(problem.checks)
  if (earlier) return { title: 'stopped.title', text: earlier, action: 'help', entry: 'earlier', light: 'alarm', key: false, cut: false }
  const differs = problem.checks.length > 0
  return {
    title: restoring ? 'stopped.back' : 'stopped.title',
    text: differs ? 'stopped.differs' : codeKey(problem.code),
    ...(differs && !restoring && problem.kind === 'help' ? { next: 'stopped.earlier' as const } : {}),
    action: problem.kind,
    entry: differs ? 'other' : problem.kind === 'help' ? 'stop' : null,
    light: 'alarm',
    key: false,
    cut: false,
  }
}

export interface End {
  title: Key
  reason: Key
  state: Key
  steps: Key[]
  entry: 'stop' | 'other'
  again: boolean
  key: boolean
  report: boolean
}

const AFTER: Record<string, Partial<Pick<End, 'title'>> & Pick<End, 'reason'>> = {
  E_ADDRESS: { title: 'stopped.address.title', reason: 'ended.reason.address' },
  E_RETURN: { title: 'stopped.unconfirmed.title', reason: 'ended.reason.return' },
  E_FLASHSTATE: { reason: 'ended.reason.report' },
}

const FINISHED: End = {
  title: 'ended.finished.title',
  reason: 'ended.finished.text',
  state: 'ended.finished.state',
  steps: ['ended.finished.open', 'ended.written.backup'],
  entry: 'stop',
  again: false,
  key: false,
  report: false,
}

const CLEAN: Record<string, Key> = { E_FLASH: 'ended.reason.before' }

const OWN: Record<string, Key> = {
  E_BL2: 'ended.reason.missed',
  E_DEVICE: 'ended.reason.device',
  E_DISK: 'ended.reason.disk',
  E_FLASH: 'ended.reason.step',
  E_HASH: 'ended.reason.data',
  E_STATE: 'stopped.codes.unknown',
  E_TAB: 'ended.reason.tab',
}

const reasonOf = ({ code, checks }: NonNullable<Simple['problem']>, written: boolean): Key => {
  const earlier = earlierOf(checks)
  if (earlier) return earlier
  if (code === 'E_BACKUP' && checks.length > 0) return checks.includes(UNNAMED) ? 'stopped.unnamed.text' : 'stopped.uncertain.text'
  if (checks.length > 0) return 'stopped.differs'
  if (code === 'E_SESSION' && written) return 'ended.reason.earlier'
  return (written ? undefined : CLEAN[code]) ?? OWN[code] ?? codeKey(code)
}

export const endView = (problem: NonNullable<Simple['problem']>, { written, installed }: Pick<WebPart, 'written' | 'installed'>): End => {
  if (problem.code === 'E_INSTALLED') return FINISHED
  if (written) {
    const after = installed && Object.hasOwn(AFTER, problem.code) ? AFTER[problem.code] : undefined
    return {
      title: after?.title ?? 'ended.title',
      reason: after?.reason ?? reasonOf(problem, written),
      state: installed ? 'ended.installed.state' : 'ended.written.state',
      steps: ['ended.written.cables', 'ended.written.backup', 'ended.written.again', 'ended.written.help'],
      entry: 'stop',
      again: false,
      key: installed,
      report: false,
    }
  }
  const uncertain = problem.code === 'E_BACKUP'
  const unfit = uncertain ? problem.checks.includes(UNNAMED) : problem.checks.length > 0
  return {
    title: 'ended.title',
    reason: reasonOf(problem, written),
    state: 'ended.clean.state',
    steps: [
      ...(unfit || problem.checks.length > 0 || problem.code === 'E_FLASHSTATE' ? ['ended.clean.earlier' as const] : []), 'ended.clean.power',
      unfit ? 'ended.clean.unfit' : 'ended.clean.again',
    ],
    entry: unfit ? 'other' : 'stop',
    again: !unfit,
    key: false,
    report: !uncertain && problem.checks.some((check) => !EARLIER[check]),
  }
}

export const helpAt = (simple: Simple): Entry | 'all' => {
  if (simple.web && simple.screen === 'stopped' && simple.problem) return endView(simple.problem, simple.web).entry
  return simple.web && simple.screen === 'done' && outcome(simple.result) === 'unverified' ? 'unverified' : 'all'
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
  { id: 'stop', q: 'web.questions.stop.q', a: 'web.questions.stop.a' },
  { id: 'other', q: 'web.questions.other.q', a: 'web.questions.other.a' },
  { id: 'unverified', q: 'web.questions.unverified.q', a: 'web.questions.unverified.a' },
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
  { id: 'unnamed', q: 'help.unnamed.q', a: 'help.unnamed.a' },
  { id: 'earlier', q: 'help.earlier.q', a: 'help.earlier.a' },
  { id: 'stop', q: 'help.stop.q', a: 'help.stop.a' },
]

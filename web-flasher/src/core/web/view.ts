import type { Contact } from '../contact'
import type { Screen, Simple, Snapshot, WebPart, WorkPart } from '../backend'
import { nonce } from '../bytes'
import { overall, stageOf, type Phase, type Resting } from './phases'

const DETAILS = 100
const NO_WEB: WebPart = { contact: null, allow: null, file: null, written: false, installed: false }

const SCREENS: Record<Resting, Screen> = { check: 'check', backup: 'backup', form: 'install', second: 'second', done: 'done' }

const emptySimple = (): Simple => ({
  screen: 'check', stage: 1, rev: 0,
  release: { state: 'none', name: null, done: 0, total: 0 },
  plug: null, work: null, disks: [], copied: 'none', problem: null, result: null,
  canRestore: false, untouched: true, restoring: false, recovery: false, resumed: false,
  details: [], web: NO_WEB,
})

const emptySnapshot = (): Snapshot => ({
  version: 1, host: 'browser', folder: '', second: null, nonce: nonce(), at: '', mode: 'forward', position: 0, rollback: null,
  started: false, canRollback: false, canGoBack: false, link: 'none', busy: null, error: null, log: [], verified: [], seq: null,
  flasher: false, versions: [], approved: false, uboots: [], pair: false, releases: null, keys: null, keyFiles: [], helper: [],
  unconfirmed: [], mirror: 'none', kept: false, first: null, barred: false, stamped: null, seen: null, demo: null,
  simple: emptySimple(), language: null,
})

const key = ({ screen, plug, problem }: Simple): string => JSON.stringify([screen, plug?.why ?? null, problem])

export class View {
  snapshot: Snapshot = emptySnapshot()
  phase: Phase = 'check'
  writing = false
  written = false
  installed = false
  file: 'save' | 'show' = 'save'
  private bar = { stage: 0, at: 0 }
  private readonly listeners = new Set<() => void>()

  get simple(): Simple {
    return this.snapshot.simple as Simple
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener)
    return () => void this.listeners.delete(listener)
  }

  whole(change: Partial<Snapshot>): void {
    this.snapshot = { ...this.snapshot, ...change }
    for (const listener of [...this.listeners]) listener()
  }

  show(change: Partial<Simple>): void {
    const before = this.simple
    const next: Simple = { ...before, stage: stageOf(this.phase), ...change }
    next.rev = key(before) === key(next) ? before.rev : before.rev + 1
    const { work } = next
    this.whole({ simple: next, busy: work && { label: '', done: work.done, total: work.total, danger: work.writing } })
  }

  web(change: Partial<WebPart>): void {
    this.show({ web: { ...(this.simple.web ?? NO_WEB), ...change } })
  }

  private blank(): WebPart {
    return { ...NO_WEB, written: this.written, installed: this.installed }
  }

  detail(line: string): void {
    this.show({ details: [...this.simple.details, line].slice(-DETAILS) })
  }

  private get ended(): boolean {
    return this.simple.screen === 'stopped'
  }

  rest(phase: Resting, problem: Simple['problem'] = null): void {
    if (this.ended) return
    const file = phase === 'second' ? this.file : null
    this.show({ screen: SCREENS[phase], plug: null, work: null, problem, web: { ...this.blank(), file } })
  }

  plug(plug: NonNullable<Simple['plug']>, contact: Contact | null = null): void {
    if (this.ended) return
    this.show({ screen: 'plug', plug, work: null, problem: null, web: { ...this.blank(), contact } })
  }

  work(part: WorkPart, done = 0, total = 0): void {
    if (this.ended) return
    const stage = stageOf(this.phase)
    const at = Math.max(overall(this.phase, done, total), this.bar.stage === stage ? this.bar.at : 0)
    this.bar = { stage, at }
    this.show({
      screen: 'working', plug: null, problem: null,
      work: { part, done, total, overall: at, writing: this.writing },
      web: { ...(this.simple.web ?? NO_WEB), contact: null, file: null, written: this.written, installed: this.installed },
    })
  }

  stopped(problem: NonNullable<Simple['problem']>): void {
    this.show({ screen: 'stopped', plug: null, work: null, web: this.blank(), problem })
  }
}

import { makeAccess } from '../access'
import type { Action, Simple, SimpleDo, Snapshot } from '../backend'
import { Uncertain, Unsupported } from '../gate'
import { readApiKey } from '../keys'
import { Stop } from '../stop'
import { cycle4, firstReport, trial } from './finish'
import {
  accept, access, baseline, close, copy, cycle2, cycle3, dryRun, open, proceed, provision, read, recognise, restartToLoader, verifyFactory, verifyPair,
  writeImage, writePair, writeRecord,
} from './install'
import type { OpenWeb, Outside, ReleaseFiles, WebClient } from './parts'
import { after, kindOf, moves, type Moving, type Phase } from './phases'
import { Run, state } from './run'
import { start } from './start'

const CONFIRM = ['unit', 'cable', 'only', 'power', 'stay', 'loss']

const STEPS: Record<Moving, (run: Run) => Promise<Phase | void>> = {
  connect: (run) => start(run, 'connect', false),
  read,
  copy,
  identify: recognise,
  accept,
  cycle2,
  open,
  'verify-factory': verifyFactory,
  access,
  provision,
  baseline,
  'system-b': writeImage('system_b'),
  'boot-b': writeImage('boot_b'),
  'record-1': writeRecord(1),
  'system-a': writeImage('system_a'),
  'boot-a': writeImage('boot_a'),
  'record-2': writeRecord(2),
  'verify-all': proceed,
  'ram-uboot': restartToLoader,
  'dry-run': dryRun,
  cycle3,
  reopen: open,
  'verify-again': proceed,
  pair: writePair,
  'verify-pair': verifyPair,
  close,
  cycle4,
  'first-report': firstReport,
  trial,
}

const stopOf = (error: unknown): Stop =>
  error instanceof Stop ? error : new Stop('E_UNEXPECTED', 'Something unexpected happened in this page.')

class Engine implements WebClient {
  readonly wifi = null
  private readonly run: Run
  private files: Promise<ReleaseFiles> | null = null
  private busy = false
  private halted = false
  private stuck = false

  constructor(outside: Outside<unknown>) {
    this.run = new Run(outside)
    if (this.keyed()) void this.load().catch(() => {})
  }

  private keyed(): boolean {
    return this.run.outside.rules.releaseKeys.length > 0
  }

  private load(): Promise<ReleaseFiles> {
    const { view, outside } = this.run
    const tell = (change: Partial<Simple['release']>): void => view.show({ release: { ...view.simple.release, ...change } })
    tell({ state: 'loading', name: null, done: 0, total: 0 })
    this.files ??= outside.release((done, total) => tell({ done, total })).then(
      (files) => {
        this.run.held.files = files
        tell({ state: 'ready', name: files.release.name })
        return files
      },
      (error: unknown) => {
        this.files = null
        tell({ state: 'refused', name: null })
        view.detail(`the release could not be used: ${stopOf(error).message}`)
        throw stopOf(error)
      },
    )
    return this.files
  }

  snapshot(): Snapshot {
    return this.run.view.snapshot
  }

  subscribe(listener: () => void): () => void {
    return this.run.view.subscribe(listener)
  }

  async act(action: Action): Promise<string | null> {
    if (action.type === 'simple') return this.simple(action.rev, action.do)
    if (action.type === 'reveal') return this.reveal()
    if (action.type !== 'language') throw state('The simple installation does not do this.')
    if (!/^[A-Za-z0-9-]{1,16}$/.test(action.code)) throw new Stop('E_ARGS', 'This is not a language.')
    this.run.view.whole({ language: action.code })
    return null
  }

  async putFile(): Promise<void> {
    throw state('The simple installation takes no files.')
  }

  close(): Promise<void> {
    return this.run.close()
  }

  private reveal(): string {
    const { access: made } = this.run.held
    if (!made) throw state('There is no key yet.')
    return readApiKey(made['stage/api.key']).key
  }

  private async simple(rev: number, wanted: SimpleDo): Promise<null> {
    if (!this.keyed()) throw new Stop('E_RELEASE', 'This page has no released system to install.')
    const { view, press } = this.run
    const present = rev === view.simple.rev
    const outdated = (): Stop => state('The page was not up to date. Try again.')
    if (wanted.go === 'allow') {
      if (!present) throw outdated()
      await this.run.allow()
      return null
    }
    if (wanted.go === 'unplugged' && present && press && view.simple.plug?.phase === 'unplug') {
      press()
      return null
    }
    if (this.busy) throw new Stop('E_BUSY', 'Another action is still running. Wait until it is done.')
    if (!present) throw outdated()
    if (this.halted) throw state('The installation has stopped. Nothing more is sent to the Echo.')
    this.busy = true
    try {
      await this.dispatch(wanted)
      return null
    } catch (error) {
      throw this.fail(stopOf(error))
    } finally {
      this.busy = false
    }
  }

  private fail(stop: Stop): Stop {
    const { view, held } = this.run
    const checks = stop instanceof Unsupported || stop instanceof Uncertain ? stop.checks : []
    const problem = { code: stop.code, kind: kindOf(stop.code, view.written, view.writing), checks, interrupted: view.writing }
    view.detail(`stopped: ${stop.code}`)
    if (!moves(view.phase) && !this.stuck && !(view.phase === 'check' && view.written)) {
      view.rest(view.phase, problem)
      return stop
    }
    this.halted = true
    this.run.unlink()
    held.session?.disconnected()
    view.stopped(problem)
    return stop
  }

  private async withBackup<T>(work: Promise<T>): Promise<T> {
    try {
      return await work
    } catch (error) {
      this.stuck = stopOf(error).code !== 'E_FILE'
      throw error
    }
  }

  private at(phase: Phase, message: string): void {
    if (this.run.view.phase !== phase) throw state(message)
  }

  private async dispatch(wanted: SimpleDo): Promise<void> {
    const { view, held } = this.run
    if (wanted.go === 'check') {
      await this.confirmed(wanted.confirm)
      return this.moving('connect')
    }
    if (wanted.go === 'retry') {
      if (view.phase !== 'check' || view.simple.release.state !== 'refused') throw state('There is nothing to try again.')
      await this.load()
      return view.rest('check')
    }
    if (wanted.go === 'backup') {
      this.at('backup', 'The backup is not the next step.')
      return this.moving('form')
    }
    if (wanted.go === 'install') {
      this.at('form', 'The installation cannot be started now.')
      held.access = await makeAccess(wanted.ssid, wanted.password)
      return this.moving('read')
    }
    if (wanted.go === 'save') {
      this.at('second', 'There is no backup to save now.')
      await this.withBackup(this.run.get('session').save(this.run.get('recognised')))
      view.file = 'show'
      return view.rest('second')
    }
    if (wanted.go === 'show') {
      this.at('second', 'No file is asked for now.')
      if (view.file !== 'show') throw state('Save the backup first.')
      view.work('saved-file')
      held.accepted = await this.withBackup(
        this.run.get('session').accept(this.run.get('recognised'), wanted.file, (done, total) => view.work('saved-file', done, total)))
      return this.moving('accept')
    }
    throw state('This is not possible here.')
  }

  private async confirmed(confirm: string[]): Promise<void> {
    const { held, outside } = this.run
    this.at('check', 'This was already confirmed.')
    if (!CONFIRM.every((id) => confirm.includes(id))) throw new Stop('E_CONFIRM', 'Confirm every point first.')
    await (this.files ?? this.load())
    this.run.alive()
    held.session ??= await outside.session()
    if (!held.session.readable()) throw new Stop('E_NOTE', 'The note of an earlier installation in this browser cannot be read.')
    const noted = held.session.phase()
    if (noted === 'writing' || noted === 'written') {
      this.run.view.written = true
      if (noted === 'written') throw new Stop('E_INSTALLED', 'This browser has already written OpenDot to an Echo.')
      throw new Stop('E_SESSION', 'An earlier installation had begun to write, so only the way back to the original system is possible.')
    }
  }

  private async moving(from: Phase): Promise<void> {
    const { run } = this
    run.view.phase = from
    while (moves(run.view.phase)) {
      run.alive()
      run.view.phase = (await STEPS[run.view.phase](run)) ?? after(run.view.phase)
    }
    run.view.rest(run.view.phase)
  }
}

export const openWeb: OpenWeb = (outside) => new Engine(outside as Outside<unknown>)

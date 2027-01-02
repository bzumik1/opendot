import type { ProblemKind, Stage } from '../backend'

const PHASES = [
  ['check', 1, 0, 0],
  ['connect', 2, 0, 0],
  ['backup', 3, 0, 0],
  ['form', 3, 0, 0],
  ['read', 3, 0, 900],
  ['copy', 3, 900, 950],
  ['identify', 3, 950, 970],
  ['second', 3, 970, 1000],
  ['accept', 4, 0, 60],
  ['cycle2', 4, 60, 80],
  ['open', 4, 80, 90],
  ['verify-factory', 4, 90, 160],
  ['access', 4, 160, 175],
  ['provision', 4, 175, 190],
  ['baseline', 4, 190, 205],
  ['system-b', 4, 205, 340],
  ['boot-b', 4, 340, 375],
  ['record-1', 4, 375, 385],
  ['system-a', 4, 385, 520],
  ['boot-a', 4, 520, 555],
  ['record-2', 4, 555, 565],
  ['verify-all', 4, 565, 650],
  ['ram-uboot', 4, 650, 665],
  ['dry-run', 4, 665, 670],
  ['cycle3', 4, 670, 690],
  ['reopen', 4, 690, 725],
  ['verify-again', 4, 725, 810],
  ['pair', 4, 810, 830],
  ['verify-pair', 4, 830, 845],
  ['close', 4, 845, 850],
  ['cycle4', 4, 850, 880],
  ['first-report', 4, 880, 930],
  ['trial', 4, 930, 1000],
  ['done', 4, 1000, 1000],
] as const satisfies readonly (readonly [string, Stage, number, number])[]

export type Phase = (typeof PHASES)[number][0]
export type Resting = 'check' | 'backup' | 'form' | 'second' | 'done'
export type Moving = Exclude<Phase, Resting>

const RESTING: readonly Phase[] = ['check', 'backup', 'form', 'second', 'done'] satisfies Resting[]
const LOST = ['E_LINK', 'E_TIMEOUT', 'E_NOJOB']
const HELP = ['E_DEVICE', 'E_ADDRESS', 'E_RETURN']
const PLUG = ['E_BL2', 'E_POWER', 'E_TOOL']
const RESTORE = ['E_FLASH', 'E_FLASHSTATE', 'E_DRYRUN', 'E_KEYS']

type Row = (typeof PHASES)[number]

const at = (phase: Phase): number => PHASES.findIndex(([name]) => name === phase)

const rowOf = (phase: Phase): Row => PHASES[at(phase)] as Row

export const moves = (phase: Phase): phase is Moving => !RESTING.includes(phase)

export const after = (phase: Phase): Phase => (PHASES[at(phase) + 1] ?? rowOf('done'))[0]

export const stageOf = (phase: Phase): Stage => rowOf(phase)[1]

export const overall = (phase: Phase, done: number, total: number): number => {
  const [, , from, to] = rowOf(phase)
  return from + (total > 0 ? Math.floor((Math.min(done, total) * (to - from)) / total) : 0)
}

export const kindOf = (code: string, written: boolean, interrupted: boolean): ProblemKind => {
  if (interrupted && LOST.includes(code)) return 'retry'
  if (HELP.includes(code)) return 'help'
  if (PLUG.includes(code)) return 'plug'
  return written && RESTORE.includes(code) ? 'restore' : 'retry'
}

import type { Snapshot } from '../core/backend'
import { stepAt } from '../core/plan'

const MAC = /\b[0-9a-f]{2}(?:[:-][0-9a-f]{2}){5}\b/gi
const PATHS = /(?:\/(?:Users|home|var|private|tmp|Volumes)\/)[^\s"',;]+/g

export const hidden = (line: string, snap: Pick<Snapshot, 'nonce' | 'folder' | 'second' | 'demo'>): string => {
  let out = line
  for (const secret of [snap.nonce, snap.folder, snap.second ?? '', snap.demo?.mac ?? '']) if (secret.length > 3) out = out.replaceAll(secret, '…')
  return out.replace(MAC, '…').replace(PATHS, '…')
}

export const sessionReport = (snap: Snapshot, now: Date, system: string): string => {
  const step = stepAt(snap.position, snap.pair)
  const safe = (line: string): string => hidden(line, snap)
  const list = (title: string, lines: string[]): string[] => ['', title, ...(lines.length > 0 ? lines.map((line) => `  ${safe(line)}`) : ['  nothing yet'])]
  return [
    'OpenDot installer, session report',
    `time: ${now.toISOString()}`,
    `kind: ${snap.demo ? 'demo with a simulated Echo' : 'real session'}`,
    `host: ${snap.host}, ${system}`,
    `place: ${snap.mode === 'rollback' ? `way back, ${snap.rollback ?? 'start'}` : `${step.id}, ${step.title}`}`,
    `connection: ${snap.link}`,
    `write not finished: ${snap.started ? 'yes' : 'no'}`,
    `way back ready: ${snap.canRollback || snap.mode === 'rollback' ? 'yes' : 'no'}`,
    `release: ${snap.releases ? `slot A ${snap.releases.a}, slot B ${snap.releases.b}, sequence ${snap.seq ?? '-'}, U-Boot ${snap.pair ? 'pair' : 'single'}` : 'not chosen'}`,
    `BL2 begins with: ${snap.first === null ? 'not read yet' : snap.first === 'unclear' ? 'not certain' : `copy ${snap.first.toUpperCase()}`}`,
    `error: ${snap.error ? `${snap.error.code}: ${safe(snap.error.text)}` : 'none'}`,
    ...list('Done and checked', snap.verified),
    ...list('Log', snap.log),
    '',
  ].join('\n')
}

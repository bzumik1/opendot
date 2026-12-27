import type { JSX } from 'preact'
import type { Snapshot } from '../core/backend'
import { stepAt } from '../core/plan'
import { Checks } from './kit'
import { useApp } from './hooks'
import { t } from './text'

const ids: string[] = t.gate.checks.map(({ id }) => id)

export const needsGate = (snap: Snapshot): boolean =>
  snap.mode === 'forward' && !snap.canRollback && !snap.started && stepAt(snap.position, snap.pair).kind === 'attach'

export const allTicked = (ticked: string[]): boolean => ids.every((id) => ticked.includes(id))

export const FirstWrite = (props: { ticked: string[]; onChange: (ticked: string[]) => void }): JSX.Element => {
  const { snap } = useApp()
  const rows = t.gate.rows
  const facts: [string, string][] = [
    [rows.backup, rows.backupValue],
    [rows.place, snap.folder],
    [rows.copy, { none: rows.copyNo, kept: rows.copyYes, lost: rows.copyLost }[snap.mirror]],
    ...(snap.releases ? [[rows.release, rows.releaseValue(snap.releases.a, snap.releases.b)] as [string, string]] : []),
    [rows.uboot, snap.pair ? rows.pair : rows.single],
    ...(snap.first ? [[rows.first, snap.first === 'a' ? rows.firstA : rows.firstUnclear] as [string, string]] : []),
  ]
  return (
    <div class="gate">
      <h3>{t.gate.title}</h3>
      <p>{t.gate.text}</p>
      <dl class="facts">
        {facts.map(([name, value]) => (
          <div key={name}>
            <dt>{name}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
      <Checks items={t.gate.checks} value={props.ticked} onChange={props.onChange} />
    </div>
  )
}

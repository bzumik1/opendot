import type { JSX } from 'preact'
import type { Snapshot } from '../core/backend'
import { stepAt } from '../core/plan'
import { Button, Heading } from './kit'
import { t } from './text'

const stateOf = (snap: Snapshot | null, lost: boolean): keyof typeof t.recover.states => {
  if (!snap) return 'start'
  if (snap.started || snap.busy?.danger || lost) return 'open'
  if (snap.mode === 'rollback') return snap.rollback === 'done' ? 'done' : 'back'
  return snap.canRollback ? 'ready' : 'none'
}

export const mayCut = (snap: Snapshot | null, lost: boolean): boolean => {
  if (!snap || lost || snap.busy || snap.started || snap.link === 'serial' || snap.seen === 'serial') return false
  if (snap.mode === 'rollback') return snap.rollback === 'check' || snap.rollback === 'done'
  return !snap.canRollback || ['report', 'finish'].includes(stepAt(snap.position, snap.pair).kind)
}

export const Recover = (props: { snap: Snapshot | null; lost: boolean; leave: () => void; goBack: (() => void) | null }): JSX.Element => {
  const state = stateOf(props.snap, props.lost)
  const dead = { q: t.recover.dead, a: mayCut(props.snap, props.lost) ? t.recover.deadClosed : t.recover.deadOpen }
  const now = t.recover.states[state] + (state === 'none' && mayCut(props.snap, props.lost) ? ` ${t.recover.mayStop}` : '')
  const title = props.snap ? 'stage-title' : 'help-title'
  return (
    <section class="panel" aria-labelledby={title}>
      <Heading id={title}>{t.recover.title}</Heading>
      <p class={state === 'open' ? 'warning' : 'note'}>
        <strong>{t.recover.now}:</strong> {now}
      </p>
      <div class="actions">
        <Button primary onClick={props.leave}>
          {t.recover.back}
        </Button>
        {props.goBack ? <Button onClick={props.goBack}>{t.recover.goBack}</Button> : null}
      </div>
      <h3>{t.recover.ask}</h3>
      {[...t.recover.cases, dead].map(({ q, a }) => (
        <details key={q} class="case">
          <summary>{q}</summary>
          <ol class="steps">
            {a.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ol>
        </details>
      ))}
      <h3>{t.recover.limitTitle}</h3>
      <p>{t.recover.limit}</p>
      {props.snap ? <p class="help">{t.recover.report}</p> : null}
    </section>
  )
}

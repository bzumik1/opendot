import type { JSX } from 'preact'
import type { Snapshot } from '../core/backend'
import { Button, Heading } from './kit'
import { t } from './text'

const stateOf = (snap: Snapshot | null): keyof typeof t.recover.states => {
  if (!snap) return 'start'
  if (snap.started) return 'open'
  if (snap.mode === 'rollback') return snap.rollback === 'done' ? 'done' : 'back'
  return snap.canRollback ? 'ready' : 'none'
}

export const Recover = (props: { snap: Snapshot | null; leave: () => void; goBack: (() => void) | null }): JSX.Element => {
  const state = stateOf(props.snap)
  const title = props.snap ? 'stage-title' : 'help-title'
  return (
    <section class="panel" aria-labelledby={title}>
      <Heading id={title}>{t.recover.title}</Heading>
      <p class={state === 'open' ? 'warning' : 'note'}>
        <strong>{t.recover.now}:</strong> {t.recover.states[state]}
      </p>
      <div class="actions">
        <Button primary onClick={props.leave}>
          {t.recover.back}
        </Button>
        {props.goBack ? <Button onClick={props.goBack}>{t.recover.goBack}</Button> : null}
      </div>
      <h3>{t.recover.ask}</h3>
      {t.recover.cases.map(({ q, a }) => (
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

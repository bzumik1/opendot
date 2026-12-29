import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import { LEFT, rollbackOrder } from '../core/plan'
import { CheckpointPanel } from './checkpoint'
import { Connect } from './connect'
import { Button, Field, Heading } from './kit'
import { Verified } from './install'
import { useApp } from './hooks'
import { t } from './text'

const volumeOf = (step: string): string => step.split(' ')[0] as string

export const doneSteps = (verified: string[], order: { step: string }[]): number => {
  const lines = verified.filter((line) => line.startsWith('Way back:'))
  let at = 0
  let count = 0
  for (const { step } of order) {
    const volume = volumeOf(step)
    const found = lines.findIndex((line, index) => index >= at && (line.includes(`VERIFIED ${volume} `) || line.includes(`VERIFIED ${volume}/`)))
    if (found < 0) break
    at = found + 1
    count++
  }
  return count
}

export const orderOf = (verified: string[]): { step: string }[] => {
  const written = verified.filter((line) => line.startsWith('Way back:')).map((line) => /VERIFIED (\w+)/.exec(line)?.[1] ?? '')
  const order = rollbackOrder(written.find((name) => name.startsWith('system_')) === 'system_a' ? 'b' : 'a')
  if (written.find((name) => name.startsWith('uboot_')) !== 'uboot_b') return order
  return [...order.slice(1, 2), ...order.slice(0, 1), ...order.slice(2)]
}

const List = (): JSX.Element => {
  const { snap } = useApp()
  const order = orderOf(snap.verified)
  const done = doneSteps(snap.verified, order)
  const active = snap.mode === 'rollback' && snap.rollback === 'write'
  const state = (index: number): keyof typeof t.rollback.state => (index < done ? 'done' : active && snap.busy && index === done ? 'now' : 'todo')
  return (
    <div>
      <h3>{t.rollback.orderTitle}</h3>
      <ol class="rollback-list">
        <li data-state={snap.mode === 'rollback' ? 'done' : 'todo'}>{t.rollback.begin}</li>
        {order.map(({ step }, index) => (
          <li key={step} data-state={state(index)} aria-current={state(index) === 'now' ? 'step' : undefined}>
            {t.rollback.steps[step] ?? step} <span class="state">({t.rollback.state[state(index)]})</span>
          </li>
        ))}
      </ol>
    </div>
  )
}

export const Rules = (): JSX.Element => (
  <div>
    <ul>
      {t.rollback.rules.map((rule) => (
        <li key={rule}>{rule}</li>
      ))}
    </ul>
    <h3>{t.rollback.recoveryTitle}</h3>
    <p>{t.rollback.recovery}</p>
  </div>
)

export const RollbackStart = (props: { leave: () => void }): JSX.Element => {
  const { snap, run, busy } = useApp()
  const [phrase, setPhrase] = useState('')
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.rollback.title}</Heading>
      <p>{t.rollback.intro}</p>
      <List />
      <Rules />
      <Field label={t.rollback.phraseLabel} value={phrase} onInput={setPhrase} />
      <Button primary disabled={busy} onClick={() => void run({ type: 'rollback', at: snap.at, input: { phrase } })}>
        {t.rollback.start}
      </Button>
      <Button onClick={props.leave}>{t.rollback.leave}</Button>
    </section>
  )
}

export const Rollback = (): JSX.Element => {
  const { snap, run, busy } = useApp()
  const [phrase, setPhrase] = useState('')
  const step = snap.rollback
  const left = snap.verified.some((line) => line.endsWith(LEFT))
  const wayBack = snap.verified.filter((line) => line.startsWith('Way back:') && !line.endsWith(LEFT))
  if (step === 'done') {
    return (
      <section class="panel" aria-labelledby="stage-title">
        <Heading>{t.rollback.doneTitle}</Heading>
        {left ? <p class="warning">{t.rollback.settingsLeft}</p> : <p>{t.rollback.doneText}</p>}
        <List />
        <Verified lines={wayBack} />
      </section>
    )
  }
  if (step === 'check') {
    return (
      <>
        <CheckpointPanel
          title={t.rollback.checkTitle}
          cold
          slot="a"
          trial={0}
          submit={async (input) => void (await run({ type: 'rollback', at: snap.at, input }))}
        />
        <details class="panel">
          <summary>{t.rollback.again}</summary>
          <p>{t.rollback.againHelp}</p>
          <Field label={t.rollback.phraseLabel} value={phrase} onInput={setPhrase} />
          <Button disabled={busy || phrase !== 'GO BACK'} onClick={() => void run({ type: 'rollback', at: snap.at, input: { phrase } })}>
            {t.rollback.againGo}
          </Button>
        </details>
      </>
    )
  }
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{step === 'leave' ? t.rollback.leaveTitle : t.rollback.title}</Heading>
      {step === 'leave' ? <p>{t.rollback.leaveText}</p> : <Rules />}
      {left ? <p class="warning">{t.rollback.settingsLeft}</p> : null}
      <List />
      {snap.link !== 'serial' ? <Connect need="serial" /> : null}
      {snap.link === 'serial' ? (
        <Button primary disabled={busy} onClick={() => void run({ type: 'rollback', at: snap.at, input: {} })}>
          {step === 'leave' ? t.rollback.leaveTitle : t.rollback.doWrite}
        </Button>
      ) : null}
      {step === 'leave' && snap.link !== 'serial' ? (
        <details>
          <summary>{t.install.leaveOff}</summary>
          <p>{t.install.leaveOffHelp}</p>
          <Button disabled={busy} onClick={() => void run({ type: 'rollback', at: snap.at, input: { off: true } })}>
            {t.install.leaveOff}
          </Button>
        </details>
      ) : null}
      <Verified lines={wayBack} />
    </section>
  )
}

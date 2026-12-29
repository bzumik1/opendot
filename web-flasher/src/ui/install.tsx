import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import { stepsFor, type Step } from '../core/plan'
import { Connect } from './connect'
import { allTicked, FirstWrite, needsGate } from './gate'
import { Button, Heading } from './kit'
import { useApp } from './hooks'
import { t } from './text'

export const Verified = (props: { lines: string[]; title?: string }): JSX.Element | null => {
  if (props.lines.length === 0) return null
  return (
    <div class="verified">
      <h3>{props.title ?? t.install.verifiedTitle}</h3>
      <ul class="plain">
        {props.lines.map((line, index) => (
          <li key={`${index}-${line}`}>
            <span class="badge">{line.includes('VERIFIED') ? 'VERIFIED' : 'Checked'}</span> <span>{line.replace(/^Way back: /, '').replace(/^VERIFIED /, '')}</span>
          </li>
        ))}
      </ul>
    </div>
  )
}

const label = (step: Step): { name: string; help: string; warn?: string } => {
  switch (step.kind) {
    case 'attach':
      return { name: t.install.attach, help: t.install.attachHelp }
    case 'presave':
      return { name: t.install.presave, help: t.install.presaveHelp }
    case 'provision':
      return { name: step.title, help: t.install.presaveHelp }
    case 'write':
      return { name: t.install.write(step.volume ?? ''), help: t.install.writeHelp }
    case 'write-pair':
      return { name: t.install.writePair, help: t.install.writePairHelp, warn: t.install.writePairWarn }
    case 'verify-pair':
      return { name: t.install.verifyPair, help: t.install.verifyPairHelp }
    default:
      return { name: t.install.leave, help: t.install.leaveHelp }
  }
}

export const DeviceStep = (props: { step: Step }): JSX.Element => {
  const { snap, run, busy } = useApp()
  const { step } = props
  const text = label(step)
  const leaving = step.kind === 'leave'
  const [ticked, setTicked] = useState<string[]>([])
  const gate = needsGate(snap)
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{step.title}</Heading>
      {text.name === step.title ? null : <p>{text.name}</p>}
      <p>{text.help}</p>
      {text.warn ? <p class="warning">{text.warn}</p> : null}
      {snap.link !== 'serial' ? <Connect need="serial" /> : null}
      {gate ? <FirstWrite ticked={ticked} onChange={setTicked} /> : null}
      {snap.link === 'serial' ? (
        <Button primary disabled={busy || (gate && !allTicked(ticked))} onClick={() => void run({ type: 'step', at: snap.at, input: {} })}>
          {leaving ? t.install.leave : t.install.run}
        </Button>
      ) : null}
      {leaving ? <p>{t.install.afterLeave}</p> : <p class="help">{t.install.nextAfter}</p>}
      {leaving && snap.link !== 'serial' ? (
        <details>
          <summary>{t.install.leaveOff}</summary>
          <p>{t.install.leaveOffHelp}</p>
          <Button disabled={busy} onClick={() => void run({ type: 'step', at: snap.at, input: { off: true } })}>
            {t.install.leaveOff}
          </Button>
        </details>
      ) : null}
      <Verified lines={snap.verified.slice(-6)} />
    </section>
  )
}

export const Dryrun = (props: { step: Step }): JSX.Element => {
  const { snap, run, busy } = useApp()
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{props.step.title}</Heading>
      <p>{t.install.dryrunHelp}</p>
      <Connect need="fastboot" />
      {snap.link === 'fastboot' ? (
        <Button primary disabled={busy} onClick={() => void run({ type: 'step', at: snap.at, input: {} })}>
          {t.install.dryrunGo}
        </Button>
      ) : null}
    </section>
  )
}

export const StepList = (): JSX.Element => {
  const { snap } = useApp()
  const steps = stepsFor(snap.pair).map((step, index) => ({ step, index })).filter((entry) => entry.step.stage === 6)
  return (
    <details class="all-steps">
      <summary>{t.install.listTitle}</summary>
      <p class="help">{t.install.listHelp}</p>
      <ol>
        {steps.map(({ step, index }) => (
          <li key={step.id} aria-current={snap.mode === 'forward' && index === snap.position ? 'step' : undefined}>
            {step.title}{' '}
            <span class="help">
              ({snap.mode === 'forward' && index < snap.position ? t.app.done : index === snap.position ? t.app.current : t.app.later})
            </span>
          </li>
        ))}
      </ol>
    </details>
  )
}

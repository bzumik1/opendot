import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import reportScript from '../../shared/report.sh?raw'
import type { StepInput } from '../core/backend'
import type { Step } from '../core/plan'
import { Button, Checks, Command, Field, Heading, Steps } from './kit'
import { DemoAnswer } from './demo'
import { useApp } from './hooks'
import { t } from './text'

const Computer = (): JSX.Element => {
  const { snap, session, hosts } = useApp()
  const words = t.preflight.host
  const mac = hosts.capabilities().system === 'mac'
  return (
    <div class="host">
      <h3>{t.preflight.hostTitle}</h3>
      <p class="ok">{session.storage === 'companion' ? words.companion : words.direct}</p>
      {snap.demo ? <p>{words.demo}</p> : null}
      <p>
        {words.folder} <span class="mono">{snap.folder}</span>
        {snap.second ? <span class="mono"> + {snap.second}</span> : null}
      </p>
      {mac && !snap.demo ? (
        <>
          <p>
            {words.mac} <code>{words.macCommand}</code>
          </p>
          <p>{words.macAccessory}</p>
        </>
      ) : null}
    </div>
  )
}

export const Preflight = (props: { step: Step }): JSX.Element => {
  const { snap, run, busy, session } = useApp()
  const [ticked, setTicked] = useState<string[]>([])
  const ids = props.step.confirm ?? []
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.preflight.title}</Heading>
      {session.storage === 'companion' ? (
        <>
          <p>{t.start.intro}</p>
          <h3>{t.preflight.before}</h3>
          <ul>
            {t.start.hardware.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        </>
      ) : null}
      <Computer />
      <p>{t.preflight.intro}</p>
      <Checks items={ids.map((id) => ({ id, label: t.preflight.items[id] ?? id }))} value={ticked} onChange={setTicked} />
      <Button primary disabled={busy || ids.some((id) => !ticked.includes(id))} onClick={() => void run({ type: 'step', at: snap.at, input: { confirm: ticked } })}>
        {t.preflight.go}
      </Button>
    </section>
  )
}

export interface Checkpoint {
  title: string
  cold: boolean
  slot: string
  trial: number
  command?: 'try-b-helper' | 'try-a'
  afterTrial?: boolean
  submit: (input: StepInput) => Promise<void>
}

export const reportCommand = (nonce: string): string => reportScript.trim().replace('n=NONCE;', `n=${nonce};`)

export const CheckpointPanel = (props: Checkpoint): JSX.Element => {
  const { snap, busy } = useApp()
  const [answer, setAnswer] = useState('')
  const [cut, setCut] = useState(false)
  const items: JSX.Element[] = []
  const ssh = (
    <li key="ssh">
      {t.report.ssh}
    </li>
  )
  if (props.command) {
    items.push(<li key="stop">{t.report.stop}</li>)
    items.push(ssh)
    if (props.command === 'try-b-helper') {
      items.push(
        <li key="run">
          {snap.helper.length > 0 ? <Command label={t.report.trialHelper} text={snap.helper.join('\n')} /> : <p class="warning">{t.report.noHelper}</p>}
        </li>,
      )
    } else {
      items.push(
        <li key="run">
          <Command label={t.report.trialRun} text={t.report.tryA} />
        </li>,
      )
    }
    items.push(<li key="wait">{t.report.trialWait}</li>)
    items.push(
      <li key="time">
        <p>{t.report.inTime}</p>
        <p class="help">{t.report.limit}</p>
        <p class="help">{t.report.missed}</p>
      </li>,
    )
  } else if (props.cold) {
    items.push(
      <li key="cut">
        <p>{t.report.cut}</p>
        <label class="check">
          <input type="checkbox" checked={cut} onChange={(event) => setCut((event.currentTarget as HTMLInputElement).checked)} />
          <span>{t.report.cutBox}</span>
        </label>
      </li>,
    )
    items.push(ssh)
  } else if (props.afterTrial) {
    items.push(<li key="wait">{t.report.noCut}</li>)
    items.push(ssh)
  } else {
    items.push(ssh)
  }
  items.push(
    <li key="cmd">
      <Command label={t.report.paste} text={reportCommand(snap.nonce)} />
    </li>,
  )
  items.push(
    <li key="answer">
      <Field label={t.report.answerLabel} help={t.report.answer} value={answer} onInput={setAnswer} multiline mono />
      <DemoAnswer onAnswer={setAnswer} />
    </li>,
  )
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{props.title}</Heading>
      <p>{t.report.expected(props.slot, props.trial)}</p>
      {props.afterTrial ? <p>{t.report.afterTrial}</p> : null}
      <h3>{t.report.stepsTitle}</h3>
      <Steps>{items}</Steps>
      <p class="help">{t.report.noPublic}</p>
      <Button
        primary
        disabled={busy || answer.trim() === '' || (props.cold && !cut)}
        onClick={async () => {
          await props.submit({ report: answer, cut: props.cold === true && cut })
          setCut(false)
        }}
      >
        {t.report.check}
      </Button>
    </section>
  )
}

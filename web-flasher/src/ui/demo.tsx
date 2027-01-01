import type { JSX } from 'preact'
import { useId, useState } from 'preact/hooks'
import type { Scenario, Trouble } from '../core/backend'
import { Button } from './kit'
import { useApp } from './hooks'
import { t } from './text'

const Pick = (props: { label: string; value: string; options: Record<string, string>; disabled: boolean; onChange: (value: string) => void }): JSX.Element => {
  const id = useId()
  return (
    <div class="field">
      <label for={id}>{props.label}</label>
      <select id={id} value={props.value} disabled={props.disabled} onChange={(event) => props.onChange((event.currentTarget as HTMLSelectElement).value)}>
        {Object.entries(props.options).map(([value, text]) => (
          <option key={value} value={value}>
            {text}
          </option>
        ))}
      </select>
    </div>
  )
}

export const DemoBar = (): JSX.Element | null => {
  const { snap, run, busy } = useApp()
  const { demo } = snap
  const [scenario, setScenario] = useState<Scenario>(demo?.scenario ?? 'ready')
  if (!demo) return null
  return (
    <aside class="demo" aria-label={t.demo.title}>
      <p>
        <strong>{t.demo.title}.</strong> {t.demo.text}
      </p>
      <details>
        <summary>{t.demo.controls}</summary>
        <Pick
          label={t.demo.trouble}
          value={demo.trouble ?? ''}
          options={t.demo.troubles}
          disabled={busy}
          onChange={(value) => void run({ type: 'demo', play: { do: 'trouble', trouble: value === '' ? null : (value as Trouble) } })}
        />
        <Pick label={t.demo.scenario} value={scenario} options={t.demo.scenarios} disabled={busy} onChange={(value) => setScenario(value as Scenario)} />
        <Button disabled={busy} onClick={() => void run({ type: 'demo', play: { do: 'restart', scenario } })}>
          {t.demo.restart}
        </Button>
      </details>
    </aside>
  )
}

export const DemoFiles = (props: { onDone?: () => void }): JSX.Element | null => {
  const { snap, run, busy } = useApp()
  if (!snap.demo) return null
  const use = async (): Promise<void> => {
    if ((await run({ type: 'demo', play: { do: 'files' } })).ok) props.onDone?.()
  }
  return (
    <div class="demo-help">
      <Button primary disabled={busy} onClick={() => void use()}>
        {t.demo.files}
      </Button>
      <p class="help">{t.demo.filesHelp}</p>
    </div>
  )
}

export const DemoAnswer = (props: { onAnswer: (text: string) => void }): JSX.Element | null => {
  const { snap, run, busy } = useApp()
  if (!snap.demo) return null
  const ask = async (): Promise<void> => {
    const result = await run({ type: 'demo', play: { do: 'answer' } })
    if (result.ok && result.value) props.onAnswer(result.value)
  }
  return (
    <div class="demo-help">
      <Button primary disabled={busy} onClick={() => void ask()}>
        {t.demo.answer}
      </Button>
      <p class="help">{t.demo.answerHelp}</p>
    </div>
  )
}

export const DemoPublished = (props: { onFill: (a: string, b: string) => void }): JSX.Element | null => {
  const { snap, busy } = useApp()
  const { demo } = snap
  if (!demo) return null
  const { a, b } = demo.published
  return (
    <div class="demo-help">
      <p>{t.demo.published}</p>
      <p class="mono small">uboot_a.fit {a}</p>
      <p class="mono small">uboot_b.fit {b}</p>
      <Button disabled={busy} onClick={() => props.onFill(a, b)}>{t.demo.fill}</Button>
    </div>
  )
}

export const DemoMac = (props: { onFill: (mac: string) => void }): JSX.Element | null => {
  const { snap, busy } = useApp()
  const { demo } = snap
  if (!demo) return null
  return (
    <div class="demo-help">
      <p>
        {t.demo.mac} <span class="mono">{demo.mac}</span>.
      </p>
      <Button disabled={busy} onClick={() => props.onFill(demo.mac)}>{t.demo.macFill}</Button>
    </div>
  )
}

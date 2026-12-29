import type { ComponentChildren, JSX } from 'preact'
import { useEffect, useId, useRef, useState } from 'preact/hooks'
import { t } from './text'
import { copyText } from './format'

export const Button = (props: {
  primary?: boolean
  disabled?: boolean
  onClick?: () => void
  children: ComponentChildren
  type?: 'button' | 'submit'
  id?: string
}): JSX.Element => (
  <button
    type={props.type ?? 'button'}
    id={props.id}
    class={props.primary ? 'button primary' : 'button'}
    disabled={props.disabled}
    onClick={props.onClick}
  >
    {props.children}
  </button>
)

export const Copy = (props: { text: string; label?: string }): JSX.Element => {
  const [state, setState] = useState<'idle' | 'done' | 'failed'>('idle')
  const timer = useRef<number | undefined>(undefined)
  useEffect(() => () => window.clearTimeout(timer.current), [])
  const click = async (): Promise<void> => {
    setState((await copyText(props.text)) ? 'done' : 'failed')
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => setState('idle'), 3000)
  }
  return (
    <span class="copy">
      <button type="button" class="button" onClick={click}>
        {props.label ?? t.copy.button}
      </button>
      <span role="status" class="copy-state">
        {state === 'done' ? t.copy.done : state === 'failed' ? t.copy.failed : ''}
      </span>
    </span>
  )
}

export const Command = (props: { text: string; label: string }): JSX.Element => {
  const id = useId()
  return (
    <div class="command">
      <p id={id} class="command-label">
        {props.label}
      </p>
      <pre tabIndex={0} aria-labelledby={id}>
        <code>{props.text}</code>
      </pre>
      <Copy text={props.text} label={`${t.copy.button}`} />
    </div>
  )
}

export const Field = (props: {
  label: string
  help?: string
  value: string
  onInput: (value: string) => void
  type?: string
  autocomplete?: string
  multiline?: boolean
  mono?: boolean
}): JSX.Element => {
  const id = useId()
  const help = `${id}-help`
  const shared = {
    id,
    value: props.value,
    'aria-describedby': props.help ? help : undefined,
    autocomplete: props.autocomplete ?? 'off',
    spellcheck: false,
    autocapitalize: 'off' as const,
    class: props.mono ? 'mono' : undefined,
  }
  return (
    <div class="field">
      <label for={id}>{props.label}</label>
      {props.help ? (
        <p id={help} class="help">
          {props.help}
        </p>
      ) : null}
      {props.multiline ? (
        <textarea {...shared} rows={4} onInput={(event) => props.onInput((event.currentTarget as HTMLTextAreaElement).value)} />
      ) : (
        <input {...shared} type={(props.type ?? 'text') as 'text'} onInput={(event) => props.onInput((event.currentTarget as HTMLInputElement).value)} />
      )}
    </div>
  )
}

export const FilePick = (props: {
  label: string
  onFiles: (files: File[]) => void
  directory?: boolean
  multiple?: boolean
  disabled?: boolean
  state?: string
}): JSX.Element => {
  const id = useId()
  const mark = (node: HTMLInputElement | null): void => {
    if (node && props.directory) node.setAttribute('webkitdirectory', '')
  }
  return (
    <div class="field">
      <label for={id}>{props.label}</label>
      <input
        id={id}
        type="file"
        ref={mark}
        multiple={props.multiple || props.directory}
        disabled={props.disabled}
        onChange={(event) => {
          const input = event.currentTarget as HTMLInputElement
          const files = [...(input.files ?? [])]
          input.value = ''
          if (files.length > 0) props.onFiles(files)
        }}
      />
      {props.state ? <p class="help">{props.state}</p> : null}
    </div>
  )
}

export const Progress = (props: { label: string; done: number; total: number; detail?: string }): JSX.Element => {
  const id = useId()
  const known = props.total > 0
  return (
    <div class="progress">
      <label for={id}>{props.label}</label>
      {known ? <progress id={id} max={props.total} value={props.done} /> : <progress id={id} />}
      {props.detail ? <p class="help">{props.detail}</p> : null}
    </div>
  )
}

export const Checks = (props: {
  items: { id: string; label: string }[]
  value: string[]
  onChange: (value: string[]) => void
}): JSX.Element => (
  <ul class="plain">
    {props.items.map((item) => (
      <li key={item.id}>
        <label class="check">
          <input
            type="checkbox"
            checked={props.value.includes(item.id)}
            onChange={(event) => {
              const on = (event.currentTarget as HTMLInputElement).checked
              props.onChange(on ? [...props.value, item.id] : props.value.filter((entry) => entry !== item.id))
            }}
          />
          <span>{item.label}</span>
        </label>
      </li>
    ))}
  </ul>
)

export const Steps = (props: { children: ComponentChildren }): JSX.Element => <ol class="steps">{props.children}</ol>

export const Heading = (props: { children: string; id?: string }): JSX.Element => (
  <h2 id={props.id ?? 'stage-title'} tabIndex={-1}>
    {props.children}
  </h2>
)

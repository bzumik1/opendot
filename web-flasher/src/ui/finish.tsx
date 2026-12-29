import type { JSX } from 'preact'
import { useLayoutEffect, useState } from 'preact/hooks'
import { Button, Copy, Field, Heading } from './kit'
import { errorOf } from './format'
import { useApp, type Problem } from './hooks'
import { t } from './text'

const Reveal = (): JSX.Element => {
  const { run, busy, session } = useApp()
  const [key, setKey] = useState<string | null>(null)
  useLayoutEffect(() => {
    if (key === null) return undefined
    const timer = window.setTimeout(() => setKey(null), 120000)
    const hide = (): void => setKey(null)
    window.addEventListener('pagehide', hide)
    return () => {
      window.clearTimeout(timer)
      window.removeEventListener('pagehide', hide)
    }
  }, [key])
  return (
    <div>
      <h3>{t.finish.keyTitle}</h3>
      <p>{t.finish.keyText}</p>
      {session.storage === 'downloads' ? <p class="warning">{t.keys.downloadsWarn}</p> : null}
      {key === null ? (
        <>
          <p class="help">{t.finish.keyHidden}</p>
          <Button
            disabled={busy}
            onClick={async () => {
              const result = await run({ type: 'reveal' })
              if (result.ok && result.value) setKey(result.value)
            }}
          >
            {t.finish.keyShow}
          </Button>
        </>
      ) : (
        <>
          <p class="command-label">{t.finish.keyLabel}</p>
          <pre class="secret" tabIndex={0}>
            <code>{key}</code>
          </pre>
          <Copy text={key} label={t.finish.keyCopy} />
          <Button onClick={() => setKey(null)}>{t.finish.keyHide}</Button>
        </>
      )}
    </div>
  )
}

const Wifi = (): JSX.Element => {
  const { session, busy, snap } = useApp()
  const [ssid, setSsid] = useState('')
  const [password, setPassword] = useState('')
  const [state, setState] = useState('')
  const [device, setDevice] = useState('')
  const [problem, setProblem] = useState<Problem | null>(null)
  const [working, setWorking] = useState(false)
  const wifi = session.client.wifi
  if (!wifi) return <p>{t.finish.none}</p>
  const send = async (): Promise<void> => {
    setProblem(null)
    setState('')
    setDevice('')
    setWorking(true)
    try {
      await wifi(ssid, password, (next) => (next.startsWith('device:') ? setDevice(next.slice(7)) : setState(next)))
    } catch (error) {
      setProblem(errorOf(error))
    } finally {
      setPassword('')
      setWorking(false)
    }
  }
  return (
    <div>
      {snap.demo ? <p class="demo-help">{t.demo.wifi}</p> : null}
      <p>{t.finish.wifiWarn}</p>
      <p>{t.finish.wifiPlain}</p>
      <p>{t.finish.wifiButton}</p>
      <Field label={t.finish.ssid} value={ssid} onInput={setSsid} />
      <Field label={t.finish.password} value={password} onInput={setPassword} type="password" autocomplete="off" />
      <Button disabled={busy || working || !ssid || !password} onClick={() => void send()}>
        {t.finish.send}
      </Button>
      <div role="status" aria-live="polite">
        {device ? <p>{t.finish.connected.replace('%s', () => device)}</p> : null}
        {state ? <p>{t.finish.states[state] ?? t.finish.states.unknown}</p> : null}
      </div>
      {problem ? (
        <div class="error" role="alert">
          <p>{problem.text}</p>
          <p class="help">
            {t.error.code}: <code>{problem.code}</code>
          </p>
        </div>
      ) : null}
    </div>
  )
}

export const Finish = (): JSX.Element => (
  <section class="panel" aria-labelledby="stage-title">
    <Heading>{t.finish.title}</Heading>
    <p class="ok">{t.finish.ready}</p>
    <p>{t.finish.intro}</p>
    <h3>{t.finish.wifiTitle}</h3>
    <Wifi />
    <Reveal />
    <h3>{t.finish.haTitle}</h3>
    <ol class="steps">
      {t.finish.ha.map((line) => (
        <li key={line}>{line}</li>
      ))}
    </ol>
  </section>
)

import type { JSX } from 'preact'
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'preact/hooks'
import type { Simple, SimpleDo, WebPart } from '../../core/backend'
import { compatLink, compatReport, type CompatInput } from '../../core/compat'
import type { Capabilities } from '../../host/types'
import { copyText, percent } from '../format'
import { useLang, type Key } from '../lang'
import { Countdown, Echo } from './art'
import { Confirm } from './dialog'
import { DEMO_WIFI, passwordError, ssidError } from './form'
import { ContactScreen, useView, wayOf } from './contact'
import { Card } from './frame'
import { endView, KIND, outcome, PART, PHASE, POINT_TEXT, POINTS, stopView, wayBack, WHY, workTitle, type Entry } from './keys'
import { Allow, Save, Show } from './web'

export interface Props {
  simple: Simple
  busy: boolean
  send: (action: SimpleDo) => void
  reveal: () => Promise<string | null>
  openHelp: (entry: Entry | 'all') => void
  machine: Pick<Capabilities, 'system' | 'browser'>
}

const Primary = (props: { disabled?: boolean; onClick?: () => void; type?: 'button' | 'submit'; children: string }): JSX.Element => (
  <button type={props.type ?? 'button'} class="button primary big" disabled={props.disabled} onClick={props.onClick}>
    {props.children}
  </button>
)

const Secondary = (props: { disabled?: boolean; onClick?: () => void; children: string }): JSX.Element => (
  <button type="button" class="button big" disabled={props.disabled} onClick={props.onClick}>
    {props.children}
  </button>
)

const Meter = (props: { done: number; total: number; label: string }): JSX.Element =>
  props.total > 0 ? <progress class="meter" max={props.total} value={props.done} aria-label={props.label} /> : <progress class="meter" aria-label={props.label} />

const useEyebrow = (simple: Simple): string => {
  const { t } = useLang()
  return wayBack(simple) ? t('flow.back') : t('flow.step', { number: simple.stage })
}

const Release = (props: { simple: Simple; busy: boolean; onRetry: () => void }): JSX.Element => {
  const { t } = useLang()
  const { state, name, done, total } = props.simple.release
  const text =
    state === 'none'
      ? t('check.release.none')
      : state === 'refused'
        ? t('check.release.refused')
        : state === 'loading'
          ? name ? t('check.release.loading', { name }) : t('check.release.loadingPlain')
          : name ? t('check.release.ready', { name }) : t('check.release.readyPlain')
  return (
    <div class="release" data-state={state}>
      <p class={state === 'none' ? 'notice' : undefined} role="status">
        {text}
      </p>
      {state === 'loading' ? <Meter done={done} total={total} label={text} /> : null}
      {state === 'refused' ? (
        <button type="button" class="button" disabled={props.busy} onClick={props.onRetry}>
          {t('stopped.retry.button')}
        </button>
      ) : null}
    </div>
  )
}

const Check = ({ simple, busy, send }: Props): JSX.Element => {
  const { t, n } = useLang()
  const [ticked, setTicked] = useState<string[]>([])
  const left = POINTS.length - ticked.length
  const none = simple.release.state === 'none'
  const release = <Release simple={simple} busy={busy} onRetry={() => send({ go: 'retry' })} />
  return (
    <Card eyebrow={useEyebrow(simple)} title={t('check.title')}>
      <p class="honest">{t(simple.web ? 'web.begin' : 'check.text')}</p>
      {none ? release : null}
      <ul class="points">
        {POINTS.map((id) => (
          <li key={id}>
            <label>
              <input
                type="checkbox"
                checked={ticked.includes(id)}
                onChange={(event) => {
                  const on = event.currentTarget.checked
                  setTicked((value) => (on ? [...value, id] : value.filter((entry) => entry !== id)))
                }}
              />
              <span class="point-title">{t(POINT_TEXT[id].title)}</span>
              <span class="point-text">{t(POINT_TEXT[id].text)}</span>
            </label>
          </li>
        ))}
      </ul>
      {none ? null : release}
      <div class="act">
        <Primary disabled={busy || left > 0 || simple.release.state !== 'ready'} onClick={() => send({ go: 'check', confirm: [...ticked] })}>
          {t('check.button')}
        </Primary>
        {left > 0 && !none ? <p class="hint">{n('check.left', left)}</p> : null}
      </div>
    </Card>
  )
}

const Plug = ({ simple, busy, send }: Props): JSX.Element | null => {
  const { t, n } = useLang()
  const eyebrow = useEyebrow(simple)
  const [pressed, setPressed] = useState(false)
  const unplugged = (): void => {
    setPressed(true)
    send({ go: 'unplugged' })
  }
  const plug = simple.plug
  if (!plug) return null
  const { why, phase, seconds } = plug
  return (
    <Card eyebrow={eyebrow} title={t(PHASE[phase].title)}>
      {phase === 'found' ? null : <p class="why">{t(WHY[why])}</p>}
      <p>{t(PHASE[phase].text)}</p>
      <Echo powered={phase === 'unplug' ? true : phase === 'found'} light={phase === 'found' ? 'found' : phase === 'unplug' ? 'idle' : 'off'} />
      {phase === 'wait' ? (
        <div class="timer">
          <Countdown seconds={seconds} total={10} />
          <p class="offscreen">{n('plug.remaining', seconds)}</p>
          <p class="hint" aria-hidden="true">{n('plug.seconds', seconds)}</p>
        </div>
      ) : null}
      <p class="keep">{t('plug.usb')}</p>
      {phase === 'unplug' ? (
        <div class="act">
          <Primary disabled={busy} onClick={unplugged}>
            {t('plug.button')}
          </Primary>
          {simple.web ? (
            <p class="hint" role="status">
              {pressed ? t('web.off.still') : ''}
            </p>
          ) : null}
        </div>
      ) : null}
    </Card>
  )
}

const Work = ({ simple }: Props): JSX.Element => {
  const { t } = useLang()
  const work = simple.work
  const share = work ? percent(work.overall, 1000) : 0
  return (
    <Card eyebrow={useEyebrow(simple)} title={t(workTitle(simple.restoring, simple.stage))}>
      <Echo powered light="busy" />
      <p class="doing" role="status">
        {work ? t(PART[work.part]) : ''}
      </p>
      <div class="overall">
        <Meter done={work?.overall ?? 0} total={work ? 1000 : 0} label={t('work.progress')} />
        <p class="share" aria-hidden="true">
          {t('work.percent', { percent: share })}
        </p>
      </div>
      {work?.writing ? (
        <p class="warn" role="alert">
          {t('work.writing')}
        </p>
      ) : (
        <p class="keep">{t('work.calm')}</p>
      )}
    </Card>
  )
}

const Backup = ({ simple, busy, send }: Props): JSX.Element => {
  const { t } = useLang()
  return (
    <Card eyebrow={useEyebrow(simple)} title={t('backup.title')}>
      <p>{t(simple.web ? 'web.backup.text' : 'backup.text')}</p>
      <Echo powered light="found" />
      <div class="act">
        <Primary disabled={busy} onClick={() => send({ go: 'backup' })}>
          {t(simple.web ? 'web.backup.button' : 'backup.button')}
        </Primary>
      </div>
    </Card>
  )
}

const Second = ({ simple, busy, send }: Props): JSX.Element => {
  const { t, code } = useLang()
  const [picked, setPicked] = useState<string | null>(null)
  const [asking, setAsking] = useState(false)
  const only = simple.disks.length === 1 ? simple.disks[0]?.id : undefined
  const chosen = picked === null ? only : simple.disks.find((disk) => disk.id === picked)?.id
  useEffect(() => {
    if (picked === null) {
      if (only !== undefined) setPicked(only)
    } else if (picked !== '' && !simple.disks.some((disk) => disk.id === picked)) setPicked('')
  }, [picked, only, simple.disks])
  const gigabytes = new Intl.NumberFormat(code, { style: 'unit', unit: 'gigabyte', maximumFractionDigits: 1 })
  return (
    <Card eyebrow={useEyebrow(simple)} title={t('second.title')}>
      <p>{t('second.text')}</p>
      {simple.copied === 'lost' ? (
        <p class="notice" role="alert">
          {t('second.lost')}
        </p>
      ) : null}
      {simple.disks.length > 0 ? (
        <fieldset class="disks">
          <legend>{t('second.disks')}</legend>
          {simple.disks.map((disk) => (
            <label key={disk.id}>
              <input type="radio" name="disk" checked={chosen === disk.id} onChange={() => setPicked(disk.id)} />
              <span class="disk-name">{disk.name}</span>
              <span class="disk-free">{t('second.free', { size: gigabytes.format(disk.free / 1e9) })}</span>
            </label>
          ))}
        </fieldset>
      ) : (
        <p class="empty" role="status">
          {t('second.none')}
        </p>
      )}
      <div class="act">
        <Primary disabled={busy || chosen === undefined} onClick={() => chosen !== undefined && send({ go: 'second', disk: chosen })}>
          {t('second.button')}
        </Primary>
        <button type="button" class="link" disabled={busy} onClick={() => setAsking(true)}>
          {t('second.skip')}
        </button>
      </div>
      {asking ? (
        <Confirm
          title={t('second.dialog.title')}
          text={t('second.dialog.text')}
          confirm={t('second.dialog.confirm')}
          cancel={t('second.dialog.cancel')}
          disabled={busy}
          onConfirm={() => {
            setAsking(false)
            send({ go: 'second-skip' })
          }}
          onCancel={() => setAsking(false)}
        />
      ) : null}
    </Card>
  )
}

export interface Wifi {
  demo: boolean
  ssid: string
  setSsid: (value: string) => void
}

const Install = ({ simple, busy, send, ssid, setSsid, demo }: Props & Wifi): JSX.Element => {
  const { t } = useLang()
  const id = useId()
  const [password, setPassword] = useState(demo ? DEMO_WIFI.password : '')
  const [shown, setShown] = useState(false)
  const [tried, setTried] = useState(false)
  const [asking, setAsking] = useState(false)
  const name = useRef<HTMLInputElement | null>(null)
  const secret = useRef<HTMLInputElement | null>(null)
  const wrongName: Key | null = tried ? ssidError(ssid) : null
  const wrongSecret: Key | null = tried ? passwordError(password) : null
  const submit = (event: Event): void => {
    event.preventDefault()
    setTried(true)
    if (ssidError(ssid)) return name.current?.focus()
    if (passwordError(password)) return secret.current?.focus()
    setAsking(true)
  }
  return (
    <Card eyebrow={useEyebrow(simple)} title={t(simple.web ? 'web.form.title' : 'install.title')}>
      <p>{t('install.text')}</p>
      {demo ? <p class="notice">{t('install.demo')}</p> : null}
      <form noValidate onSubmit={submit}>
        <div class="entry">
          <label for={`${id}-name`}>{t('install.ssid')}</label>
          <input
            id={`${id}-name`}
            ref={name}
            type="text"
            value={ssid}
            autocomplete="off"
            autocapitalize="off"
            spellcheck={false}
            aria-invalid={wrongName ? 'true' : undefined}
            aria-describedby={`${id}-name-help`}
            onInput={(event) => setSsid(event.currentTarget.value)}
          />
          <p id={`${id}-name-help`} class={wrongName ? 'wrong' : 'hint'}>
            {t(wrongName ?? 'install.ssidHelp')}
          </p>
        </div>
        <div class="entry">
          <label for={`${id}-secret`}>{t('install.password')}</label>
          <div class="secret-row">
            <input
              id={`${id}-secret`}
              ref={secret}
              type={(shown ? 'text' : 'password') as 'text'}
              value={password}
              autocomplete="off"
              autocapitalize="off"
              spellcheck={false}
              aria-invalid={wrongSecret ? 'true' : undefined}
              aria-describedby={`${id}-secret-help`}
              onInput={(event) => setPassword(event.currentTarget.value)}
            />
            <button type="button" class="button" aria-label={t(shown ? 'install.hideLabel' : 'install.showLabel')} onClick={() => setShown(!shown)}>
              {t(shown ? 'install.hide' : 'install.show')}
            </button>
          </div>
          <p id={`${id}-secret-help`} class={wrongSecret ? 'wrong' : 'hint'}>
            {t(wrongSecret ?? 'install.passwordHelp')}
          </p>
        </div>
        {simple.copied === 'done' || simple.copied === 'declined' ? <p class="hint">{t(`copied.${simple.copied}`)}</p> : null}
        <div class="act">
          <Primary type="submit" disabled={busy}>
            {t(simple.web ? 'web.form.button' : 'install.button')}
          </Primary>
        </div>
      </form>
      {asking ? (
        <Confirm
          title={t(simple.web ? 'web.form.dialog.title' : 'install.dialog.title')}
          text={t(simple.web ? 'web.form.dialog.text' : 'install.dialog.text')}
          confirm={t(simple.web ? 'web.form.dialog.confirm' : 'install.dialog.confirm')}
          cancel={t('install.dialog.cancel')}
          disabled={busy}
          onConfirm={() => {
            setAsking(false)
            send({ go: 'install', ssid, password })
          }}
          onCancel={() => setAsking(false)}
        />
      ) : null}
    </Card>
  )
}

const HomeKey = (props: { reveal: () => Promise<string | null>; busy: boolean; secondary?: boolean; once?: boolean }): JSX.Element => {
  const { t } = useLang()
  const Action = props.secondary ? Secondary : Primary
  const [key, setKey] = useState<string | null>(null)
  const [copied, setCopied] = useState<'done' | 'failed' | null>(null)
  useLayoutEffect(() => {
    if (key === null) return undefined
    const hide = (): void => setKey(null)
    const timer = window.setTimeout(hide, 120000)
    window.addEventListener('pagehide', hide)
    return () => {
      window.clearTimeout(timer)
      window.removeEventListener('pagehide', hide)
    }
  }, [key])
  useEffect(() => setCopied(null), [key])
  return (
    <div class="home-key">
      <h3>{t('done.key.title')}</h3>
      <p>{t('done.key.text')}</p>
      {props.once ? <p class="keep">{t('done.key.once')}</p> : null}
      {key === null ? (
        <Action disabled={props.busy} onClick={() => void props.reveal().then(setKey)}>
          {t('done.key.show')}
        </Action>
      ) : (
        <>
          <pre class="key" tabIndex={0} aria-label={t('done.key.label')}>
            <code>{key}</code>
          </pre>
          <div class="row">
            <Action onClick={() => void copyText(key).then((ok) => setCopied(ok ? 'done' : 'failed'))}>{t('done.key.copy')}</Action>
            <button type="button" class="button" onClick={() => setKey(null)}>
              {t('done.key.hide')}
            </button>
          </div>
        </>
      )}
      <p class="hint" role="status">
        {copied === 'done' ? t('done.key.copied') : copied === 'failed' ? t('done.key.failed') : ''}
      </p>
    </div>
  )
}

const Done = ({ simple, busy, reveal, openHelp }: Props): JSX.Element => {
  const { t } = useLang()
  const kind = outcome(simple.result)
  const good = kind === 'started'
  return (
    <Card eyebrow={useEyebrow(simple)} title={t(`done.${kind}.title`)}>
      <p class={good ? 'lead' : 'notice'}>{t(`done.${kind}.text`)}</p>
      {simple.web && kind === 'waiting' ? <p class="keep">{t('web.waiting')}</p> : null}
      <Echo plain={simple.web !== undefined} powered light={good ? 'done' : 'idle'} />
      {simple.result?.name ? <p class="center">{t('done.name', { name: simple.result.name })}</p> : null}
      {simple.copied === 'lost' ? <p class="wrong">{t('copied.lost')}</p> : null}
      {kind === 'unverified' ? (
        <div class="act">
          <Primary onClick={() => openHelp('unverified')}>{t('stopped.help.button')}</Primary>
        </div>
      ) : null}
      <HomeKey key={`${kind}/${simple.result?.name ?? ''}`} reveal={reveal} busy={busy} secondary={kind === 'unverified'} once={simple.web !== undefined} />
      {kind === 'unverified' || kind === 'waiting' ? null : (
        <>
          <h3>{t('done.ha.title')}</h3>
          <ol class="numbered">
            <li>{t('done.ha.one')}</li>
            <li>{t('done.ha.two')}</li>
            <li>{t('done.ha.three')}</li>
          </ol>
          <div class="limits">
            <h3>{t('done.limits.title')}</h3>
            <ul>
              <li>{t('done.limits.voice')}</li>
              <li>{t('done.limits.sound')}</li>
              <li>{t('done.limits.updates')}</li>
            </ul>
          </div>
        </>
      )}
    </Card>
  )
}

const Restore = ({ simple, busy, send }: Props): JSX.Element => {
  const { t } = useLang()
  const [asking, setAsking] = useState(false)
  return (
    <Card eyebrow={useEyebrow(simple)} title={t('restore.title')}>
      <p>{t('restore.text')}</p>
      <Echo powered light="idle" />
      <div class="act">
        <Primary disabled={busy} onClick={() => setAsking(true)}>
          {t('restore.button')}
        </Primary>
        {simple.recovery ? null : (
          <button type="button" class="link" disabled={busy} onClick={() => send({ go: 'restore-cancel' })}>
            {t('restore.cancel')}
          </button>
        )}
      </div>
      {asking ? (
        <Confirm
          title={t('restore.dialog.title')}
          text={t('restore.dialog.text')}
          confirm={t('restore.dialog.confirm')}
          cancel={t('restore.dialog.cancel')}
          disabled={busy}
          onConfirm={() => {
            setAsking(false)
            send({ go: 'restore', sure: true })
          }}
          onCancel={() => setAsking(false)}
        />
      ) : null}
    </Card>
  )
}

const Restored = ({ simple }: Props): JSX.Element => {
  const { t } = useLang()
  return (
    <Card eyebrow={useEyebrow(simple)} title={t('restored.title')}>
      <p class="lead">{t('restored.text')}</p>
      <Echo powered light="done" />
    </Card>
  )
}

const Compat = ({ input, demo }: { input: CompatInput; demo: boolean }): JSX.Element => {
  const { t } = useLang()
  const [copied, setCopied] = useState<'done' | 'failed' | null>(null)
  const report = compatReport(input)
  return (
    <details class="compat">
      <summary>{t('compat.summary')}</summary>
      <p>{t('compat.what')}</p>
      <pre tabIndex={0} aria-label={t('compat.label')}>
        {report}
      </pre>
      {demo ? (
        <p class="hint">{t('compat.demo')}</p>
      ) : (
        <>
          <p class="hint">{t('compat.public')}</p>
          <button type="button" class="link" onClick={() => void window.open(compatLink(input), '_blank', 'noopener,noreferrer')}>
            {t('compat.open')}
          </button>
        </>
      )}
      <button type="button" class="button" onClick={() => void copyText(report).then((ok) => setCopied(ok ? 'done' : 'failed'))}>
        {t('compat.copy')}
      </button>
      <p class="hint" role="status">
        {copied === 'done' ? t('compat.copied') : copied === 'failed' ? t('compat.failed') : ''}
      </p>
    </details>
  )
}

const Stopped = ({ simple, busy, send, reveal, openHelp, demo, machine }: Props & Wifi): JSX.Element => {
  const { t } = useLang()
  const eyebrow = useEyebrow(simple)
  const problem = simple.problem ?? { code: 'E_UNEXPECTED', kind: 'help' as const, checks: [], interrupted: false }
  const view = stopView(problem, simple.restoring)
  const action: Record<typeof problem.kind, () => void> = {
    retry: () => send({ go: 'retry' }),
    plug: () => send({ go: 'unplugged' }),
    help: () => openHelp(view.entry ?? 'all'),
    restore: () => send({ go: 'restore-ask' }),
  }
  const unchanged = problem.checks.length > 0 && simple.untouched && view.entry !== 'earlier'
  return (
    <Card eyebrow={eyebrow} title={t(view.title)}>
      {view.text ? (
        <p class="notice">
          {t(view.text)}
          {unchanged ? ` ${t('stopped.unchanged')}` : ''}
        </p>
      ) : null}
      <Echo powered light={view.light} />
      {view.action ? (
        <>
          {view.cut ? null : <p>{t(view.next ?? KIND[view.action].next)}</p>}
          <div class="act">
            <Primary disabled={busy && view.action !== 'help'} onClick={action[view.action]}>
              {t(KIND[view.action].button)}
            </Primary>
            {view.cut ? (
              <button type="button" class="quiet" disabled={busy} onClick={() => send({ go: 'unplugged' })}>
                {t('stopped.interrupted.button')}
              </button>
            ) : null}
          </div>
        </>
      ) : null}
      {view.key ? <HomeKey key={problem.code} reveal={reveal} busy={busy} secondary /> : null}
      {unchanged && !simple.recovery ? (
        <Compat key={problem.checks.join()} demo={demo} input={{ checks: problem.checks, release: simple.release.name, system: machine.system, browser: machine.browser }} />
      ) : null}
    </Card>
  )
}

const Ended = ({ simple, web, busy, reveal, demo, machine }: Props & Wifi & { web: WebPart }): JSX.Element => {
  const { t } = useLang()
  const eyebrow = useEyebrow(simple)
  const problem = simple.problem ?? { code: 'E_UNEXPECTED', kind: 'help' as const, checks: [], interrupted: false }
  const view = endView(problem, web)
  return (
    <Card eyebrow={eyebrow} title={t(view.title)}>
      <p class="notice">{t(view.reason)}</p>
      <p>{t(view.state)}</p>
      <ul>
        {view.steps.map((step) => (
          <li key={step}>{t(step)}</li>
        ))}
      </ul>
      {view.again ? (
        <div class="act">
          <Primary onClick={() => window.location.reload()}>{t('ended.clean.button')}</Primary>
        </div>
      ) : null}
      {view.key ? <HomeKey key={problem.code} reveal={reveal} busy={busy} secondary once /> : null}
      {view.report ? (
        <Compat key={problem.checks.join()} demo={demo} input={{ checks: problem.checks, release: simple.release.name, system: machine.system, browser: machine.browser }} />
      ) : null}
    </Card>
  )
}

export const Screens = (props: Props & Wifi): JSX.Element => {
  const web = props.simple.web
  const view = useView(web?.contact ?? null)
  if (web?.allow) return <Allow {...props} />
  if (web?.file === 'save') return <Save {...props} />
  if (web?.file === 'show') return <Show {...props} />
  if (web?.contact && view) return <ContactScreen view={view} way={wayOf(props.machine)} flow={web.contact} stage={props.simple.stage} why={props.simple.plug?.why ?? 'connect'} written={web.written} />
  if (web && props.simple.screen === 'stopped') return <Ended {...props} web={web} />
  switch (props.simple.screen) {
    case 'check':
      return <Check {...props} />
    case 'plug':
      return <Plug {...props} />
    case 'working':
      return <Work {...props} />
    case 'backup':
      return <Backup {...props} />
    case 'second':
      return <Second {...props} />
    case 'install':
      return <Install {...props} />
    case 'done':
      return <Done {...props} />
    case 'restore':
      return <Restore {...props} />
    case 'restored':
      return <Restored {...props} />
    default:
      return <Stopped {...props} />
  }
}

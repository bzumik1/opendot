import type { JSX } from 'preact'
import { useEffect, useRef, useState } from 'preact/hooks'
import type { Action, Client, Fault, SimpleDo, Simple, Snapshot } from '../../core/backend'
import type { Capabilities, LostReason } from '../../host/types'
import { errorOf } from '../format'
import { useLang } from '../lang'
import { Confirm, ExpertConfirm } from './dialog'
import { Card, Details, Frame, type HelpAt, type Pill } from './frame'
import { movesFocus, sayOf, useView, wayOf } from './contact'
import { DEMO_WIFI } from './form'
import { announced, FAULTS, helpAt, outcome, refusedKey, usesSerial, wayBack, WEB_QUESTIONS } from './keys'
import { Screens } from './screens'

const SPEEDS = [1, 10, 60]

const Demo = (props: { snap: Snapshot; busy: boolean; run: (action: Action) => Promise<string | null> }): JSX.Element | null => {
  const { t } = useLang()
  const [fault, setFault] = useState<Fault>('none')
  const [speed, setSpeed] = useState(1)
  const demo = props.snap.demo
  if (!demo) return null
  return (
    <details class="demo-pill">
      <summary>{t('demo.title')}</summary>
      <div class="demo-body">
        <p class="hint">{t('demo.text')}</p>
        <label>
          {t('demo.fault')}
          <select value={fault} onChange={(event) => setFault(event.currentTarget.value as Fault)}>
            {(Object.keys(FAULTS) as Fault[]).map((value) => (
              <option key={value} value={value}>
                {t(FAULTS[value])}
              </option>
            ))}
          </select>
        </label>
        <label>
          {t('demo.speed')}
          <select value={String(speed)} onChange={(event) => setSpeed(Number(event.currentTarget.value))}>
            {SPEEDS.map((value) => (
              <option key={value} value={String(value)}>
                {t('demo.times', { speed: value })}
              </option>
            ))}
          </select>
        </label>
        <button type="button" class="button" disabled={props.busy} onClick={() => void props.run({ type: 'demo', play: { do: 'restart', scenario: demo.scenario, fault, speed } })}>
          {t('demo.restart')}
        </button>
      </div>
    </details>
  )
}

const lostView = (reason: LostReason) =>
  reason === 'taken' ? ({ title: 'gone.taken.title', text: 'gone.taken.text' } as const) : ({ title: 'gone.title', text: 'gone.text' } as const)

export const SimpleSession = (props: { client: Client; snap: Snapshot; simple: Simple; lost: LostReason | null; machine: Capabilities; onExpert?: () => void }): JSX.Element => {
  const { client, snap, simple, lost, machine } = props
  const { t, code } = useLang()
  const turn = `${snap.nonce}/${simple.rev}`
  const problem = simple.problem
  const contact = useView(simple.web?.contact ?? null)
  const where = [
    snap.nonce,
    simple.screen,
    simple.plug?.phase,
    simple.screen === 'stopped' ? `${problem?.code}/${problem?.kind}/${problem?.interrupted}` : '',
    simple.screen === 'done' ? outcome(simple.result) : '',
    simple.web?.allow,
    simple.web?.file,
    contact?.phase,
    lost,
  ].join('|')
  const interrupting = lost !== null || simple.screen === 'plug' || simple.screen === 'stopped' || simple.screen === 'done'
  const flight = useRef<{ turn: string } | null>(null)
  const [, setFlights] = useState(0)
  const [failed, setFailed] = useState<string | null>(null)
  const [leaving, setLeaving] = useState<string | null>(null)
  const [cutting, setCutting] = useState<string | null>(null)
  const [opened, setOpened] = useState<{ at: NonNullable<HelpAt>; where: string } | null>(null)
  const [typed, setTyped] = useState<{ nonce: string; ssid: string } | null>(null)
  const shown = useRef(where)
  const help = opened && (!interrupting || opened.where === where) ? opened.at : null
  const setHelp = (at: HelpAt): void => setOpened(at === null ? null : { at: at === 'all' ? helpAt(simple) : at, where })
  const ssid = typed?.nonce === snap.nonce ? typed.ssid : snap.demo ? DEMO_WIFI.ssid : ''

  const now = (): string => {
    const latest = client.snapshot()
    return `${latest.nonce}/${latest.simple?.rev}`
  }
  const run = async (action: Action): Promise<string | null> => {
    const asked = now()
    if (flight.current?.turn === asked) return null
    const mine = { turn: asked }
    flight.current = mine
    setFlights((count) => count + 1)
    setFailed(null)
    try {
      return await client.act(action)
    } catch (error) {
      const refused = errorOf(error).code
      const view = client.snapshot().simple
      const moved = now() !== asked
      const own = view?.problem?.code === refused
      if (moved && (!own || view?.screen === 'stopped')) return null
      const unsure = action.type === 'simple' && action.do.go === 'unplugged' && !action.do.sure
      if (refused === 'E_CONFIRM' && unsure) setCutting(asked)
      else setFailed(refused)
      return null
    } finally {
      if (flight.current === mine) {
        flight.current = null
        setFlights((count) => count + 1)
      }
    }
  }
  const send = (step: SimpleDo): void => void run({ type: 'simple', rev: simple.rev, do: step })

  useEffect(() => {
    if (shown.current === where) return
    shown.current = where
    setFailed(null)
    if (contact && !movesFocus(contact.phase)) return
    if (interrupting) setOpened((value) => (value && value.where !== where ? null : value))
    window.scrollTo(0, 0)
    document.getElementById('stage-title')?.focus({ preventScroll: true })
  }, [where])

  const writing = simple.work?.writing === true && lost === null
  const unfinished = simple.web?.written === true && simple.screen !== 'stopped' && (simple.screen !== 'done' || outcome(simple.result) === 'waiting')
  const guarded = writing || unfinished
  useEffect(() => {
    if (!guarded) return undefined
    const guard = (event: BeforeUnloadEvent): void => event.preventDefault()
    window.addEventListener('beforeunload', guard)
    return () => window.removeEventListener('beforeunload', guard)
  }, [guarded])

  const language = useRef(code)
  useEffect(() => {
    if (language.current === code) return
    language.current = code
    if (snap.language !== undefined) void client.act({ type: 'language', code }).catch((error: unknown) => setFailed(errorOf(error).code))
  }, [code])

  const connected = snap.link !== 'none' || simple.plug?.phase === 'found' || (contact?.phase === 'sending' && contact.done > 0)
  const pill: Pill | null = lost ? 'lost' : snap.demo ? 'demo' : !usesSerial(simple) ? null : connected ? 'connected' : 'waiting'
  const calm = !writing && !lost && simple.screen !== 'working' && simple.screen !== 'plug'
  const mayLeave = calm && !simple.canRestore && simple.screen !== 'restored' && simple.web?.written !== true
  const mayRestore = calm && simple.canRestore && !wayBack(simple)
  const checking = simple.screen === 'done' && outcome(simple.result) === 'waiting'
  const busy = flight.current?.turn === turn
  const wrong = failed ?? (simple.screen === 'stopped' ? null : problem?.code) ?? null
  const codes = [...new Set([wrong, simple.screen === 'stopped' ? problem?.code : null].filter((value): value is string => !!value))]
  const checks = problem?.checks ?? []
  const lines = [
    ...codes.map((value) => t('error.code', { code: value })),
    ...(checks.length > 0 ? [t('details.checks', { list: checks.join(', ') })] : []),
    ...(contact?.fault ? [t('error.code', { code: contact.fault.code }), contact.fault.text] : []),
    ...simple.details,
  ]

  return (
    <Frame
      stage={wayBack(simple) ? null : simple.stage}
      complete={simple.screen === 'done' && outcome(simple.result) === 'started'}
      pill={pill}
      onExpert={mayLeave ? () => setLeaving(turn) : null}
      restore={mayRestore && !checking ? () => send({ go: 'restore-ask' }) : null}
      help={help}
      setHelp={setHelp}
      questions={simple.web === undefined ? undefined : WEB_QUESTIONS}
      says={lost ? '' : contact ? sayOf(contact, wayOf(machine), t) : announced(simple).map((key) => t(key)).join(' ')}
    >
      {simple.resumed && !lost ? <p class="banner">{t('resumed')}</p> : null}
      {wrong !== null && !lost ? (
        <div class="banner error" role="alert">
          <p>
            {t('error.action')} {t(refusedKey(wrong, simple))}
          </p>
        </div>
      ) : null}
      {lost ? (
        <div role="alert">
          <Card title={t(lostView(lost).title)}>
            <p>{t(lostView(lost).text)}</p>
          </Card>
        </div>
      ) : (
        <Screens
          key={snap.nonce}
          simple={simple}
          busy={busy}
          send={send}
          reveal={() => run({ type: 'reveal' })}
          openHelp={setHelp}
          machine={machine}
          demo={snap.demo !== null}
          ssid={ssid}
          setSsid={(value) => setTyped({ nonce: snap.nonce, ssid: value })}
        />
      )}
      <Details lines={lines} />
      <Demo snap={snap} busy={busy} run={run} />
      {cutting === turn && !lost ? (
        <Confirm
          title={t('stopped.cut.title')}
          text={t('stopped.cut.text')}
          confirm={t('stopped.cut.confirm')}
          cancel={t('stopped.cut.cancel')}
          disabled={busy}
          onConfirm={() => {
            setCutting(null)
            send({ go: 'unplugged', sure: true })
          }}
          onCancel={() => setCutting(null)}
        />
      ) : null}
      {leaving === turn && mayLeave ? (
        <ExpertConfirm
          demo={snap.demo !== null}
          disabled={busy}
          onConfirm={() => {
            setLeaving(null)
            if (props.onExpert) props.onExpert()
            else send({ go: 'expert' })
          }}
          onCancel={() => setLeaving(null)}
        />
      ) : null}
    </Frame>
  )
}

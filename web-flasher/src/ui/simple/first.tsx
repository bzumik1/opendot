import type { ComponentChildren, JSX } from 'preact'
import { useEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Stage } from '../../core/backend'
import { contact, REST_SECONDS, type Contact, type Miss, type View, type Way } from '../../core/contact'
import { plan } from '../../core/plan'
import { offer, type Offer } from '../../core/release'
import { Stop } from '../../core/stop'
import { contactWay } from '../../host/capabilities'
import { takeTab, type LockEnvironment } from '../../host/guard'
import { bundledRelease } from '../../host/release'
import type { Capabilities } from '../../host/types'
import { webSerial } from '../../host/web-serial'
import { percent } from '../format'
import { useLang, type Key } from '../lang'
import { Countdown, Echo, type Light } from './art'
import { ExpertConfirm } from './dialog'
import { Card, Details, Frame, useHelp } from './frame'
import { WEB_QUESTIONS } from './keys'

const FIREFOX_AFTER = 3

const MISSED: Record<Miss, Key> = {
  gone: 'web.missed.gone',
  late: 'web.missed.late',
  blocked: 'web.missed.blocked',
  busy: 'web.missed.busy',
  failed: 'web.missed.failed',
  silent: 'web.missed.silent',
}

const Primary = (props: { onClick: () => void; focus?: boolean; children: string }): JSX.Element => {
  const node = useRef<HTMLButtonElement | null>(null)
  useEffect(() => {
    if (props.focus) node.current?.focus()
  }, [props.focus])
  return (
    <div class="act">
      <button ref={node} type="button" class="button primary big" onClick={props.onClick}>
        {props.children}
      </button>
    </div>
  )
}

const Art = (props: { powered: boolean; light: Light }): JSX.Element => <Echo plain powered={props.powered} light={props.light} />

const Step = (props: { view: View; eyebrow: string; title: string; below?: boolean; children: ComponentChildren }): JSX.Element => {
  const { t } = useLang()
  const { leftover } = props.view
  return (
    <Card eyebrow={props.eyebrow} title={props.title} below={props.below || leftover}>
      {leftover ? <p>{t('web.leftover')}</p> : null}
      {props.children}
    </Card>
  )
}

const Technique = (): JSX.Element => {
  const { t } = useLang()
  return (
    <ol>
      <li>{t('web.plugNow.mouse')}</li>
      <li>{t('web.plugNow.enter')}</li>
      <li>{t('web.plugNow.miss')}</li>
    </ol>
  )
}

export const ContactScreen = (props: { view: View; way: Way; flow: Contact; stage: Stage }): JSX.Element => {
  const { t, n } = useLang()
  const { view, way, flow } = props
  const step = t('flow.step', { number: props.stage })
  const beat = view.beat === 0 ? t('web.count.now') : String(view.beat)
  const firefox = way === 'dialog' && view.misses >= FIREFOX_AFTER ? <p>{t('web.missed.firefox')}</p> : null
  switch (view.phase) {
    case 'check':
      return (
        <Step view={view} eyebrow={step} title={t('web.check.title')}>
          <p>{t('web.check.text')}</p>
          <Art powered light="idle" />
          <Primary onClick={flow.begin}>{t('web.check.button')}</Primary>
        </Step>
      )
    case 'off':
      return (
        <Step view={view} eyebrow={step} title={t('web.off.title')}>
          <p>{t('web.off.text')}</p>
          <Art powered light="idle" />
          <Primary onClick={flow.unplugged}>{t('web.off.button')}</Primary>
        </Step>
      )
    case 'rest':
      return (
        <Step view={view} eyebrow={step} title={t('web.rest.title')}>
          <p>{t('web.rest.text')}</p>
          <div class="timer">
            <Countdown seconds={view.seconds} total={REST_SECONDS} />
            <p class="offscreen">{n('plug.remaining', view.seconds)}</p>
          </div>
        </Step>
      )
    case 'ready':
      return (
        <Step view={view} eyebrow={step} title={t('web.ready.title')}>
          <p>{t('web.ready.text')}</p>
          <Art powered={false} light="off" />
          <Primary onClick={flow.count}>{t('web.ready.button')}</Primary>
        </Step>
      )
    case 'count':
      return (
        <Step view={view} eyebrow={step} title={t('web.count.title')}>
          <p>{t('web.count.text')}</p>
          <p class="beat" aria-hidden="true">
            {beat}
          </p>
        </Step>
      )
    case 'click':
      return (
        <Step view={view} eyebrow={step} title={t('web.click.title')}>
          <p>{t('web.click.text')}</p>
          <p class="beat" aria-hidden="true">
            {view.seconds}
          </p>
          <Primary focus onClick={flow.click}>
            {t('web.click.button')}
          </Primary>
        </Step>
      )
    case 'hold':
      return (
        <Step view={view} eyebrow={step} title={t('web.hold.title')}>
          <p>{t('web.hold.text')}</p>
          <progress class="meter" aria-label={t('web.hold.title')} />
        </Step>
      )
    case 'pick':
      return (
        <Step view={view} eyebrow={step} title={t('web.pick.title')}>
          <p>{t('web.pick.text')}</p>
          <Technique />
          <Primary onClick={flow.pick}>{t('web.pick.button')}</Primary>
        </Step>
      )
    case 'asking':
      return way === 'countin' ? (
        <Step view={view} eyebrow={step} title={t('web.answer.title')}>
          <p>{t('web.answer.text')}</p>
          <p class="keep">{t('web.answer.addon')}</p>
        </Step>
      ) : (
        <Step view={view} eyebrow={step} title={t('web.plugNow.title')} below>
          <p>{t('web.plugNow.text')}</p>
          <Technique />
        </Step>
      )
    case 'closed':
      return (
        <Step view={view} eyebrow={step} title={t('web.closed.title')}>
          <p>{t('web.closed.text')}</p>
          <Primary focus onClick={flow.pick}>
            {t('web.closed.button')}
          </Primary>
          <div class="act">
            <button type="button" class="button big" onClick={flow.nothing}>
              {t('web.closed.gone')}
            </button>
          </div>
          <p class="keep">{t('web.closed.help')}</p>
        </Step>
      )
    case 'plug':
      return (
        <Step view={view} eyebrow={step} title={t('web.plug.title')}>
          <p>{t('web.plug.text')}</p>
          <Art powered={false} light="off" />
          <div class="act">
            <button type="button" class="button big" onClick={flow.nothing}>
              {t('web.plug.nothing')}
            </button>
          </div>
        </Step>
      )
    case 'sending':
      return (
        <Step view={view} eyebrow={step} title={t('web.sending.title')}>
          <p>{t('web.sending.text')}</p>
          <Art powered light="busy" />
          <progress class="meter" max={view.total} value={view.done} aria-label={t('web.sending.title')} />
          <p class="share" aria-hidden="true">
            {t('work.percent', { percent: percent(view.done, view.total) })}
          </p>
        </Step>
      )
    case 'missed':
      return (
        <Step view={view} eyebrow={step} title={t('web.missed.title')}>
          <p>{t(MISSED[view.miss ?? 'failed'])}</p>
          <p class="keep">{t('web.missed.calm')}</p>
          <Primary onClick={flow.again}>{t('web.missed.button')}</Primary>
          {firefox}
        </Step>
      )
    case 'help':
      return (
        <Step view={view} eyebrow={step} title={t('web.help.title')}>
          <p>{t('web.help.text')}</p>
          <ul>
            <li>{t('web.help.cable')}</li>
            <li>{t('web.help.power')}</li>
            <li>{t('web.help.mac')}</li>
            <li>{t('web.help.linux')}</li>
            <li>{t('web.help.other')}</li>
          </ul>
          <Primary onClick={flow.again}>{t('web.help.button')}</Primary>
          {firefox}
        </Step>
      )
    case 'forgotten':
      return (
        <Step view={view} eyebrow={step} title={t('web.forgotten.title')}>
          <p>{t('web.forgotten.text')}</p>
          <p class="keep">{t('web.missed.calm')}</p>
          <Primary onClick={flow.again}>{t('web.forgotten.button')}</Primary>
          {firefox}
        </Step>
      )
    case 'sent':
      return <Sent view={view} />
  }
}

const Sent = ({ view }: { view: View }): JSX.Element => {
  const { t } = useLang()
  return (
    <Step view={view} eyebrow={t('flow.step', { number: 2 })} title={t('web.sent.title')}>
      <p>{t(view.started === 'confirmed' ? 'web.sent.confirmed' : 'web.sent.unknown')}</p>
      <Art powered light="found" />
      <p class="keep">{t('web.sent.next')}</p>
    </Step>
  )
}

export const useView = (flow: Contact | null): View | null => {
  const [, setTurn] = useState(0)
  useEffect(() => {
    const turn = (): void => setTurn((count) => count + 1)
    turn()
    return flow?.subscribe(turn)
  }, [flow])
  return flow?.view() ?? null
}

export const beatOf = (view: View | null, t: ReturnType<typeof useLang>['t']): string => (view?.phase !== 'count' ? '' : view.beat === 0 ? t('web.count.now') : String(view.beat))

export const movesFocus = (phase: View['phase'] | undefined): boolean => phase !== 'click' && phase !== 'closed'

type Refused = 'taken' | 'unready' | null

const useContact = (way: Way, ready: Extract<Offer, { kind: 'ready' }>): { flow: Contact | null; view: View | null; refused: Refused } => {
  const [flow, setFlow] = useState<Contact | null>(null)
  const [view, setView] = useState<View | null>(null)
  const [refused, setRefused] = useState<Refused>(null)
  useEffect(() => {
    let closed = false
    let end = (): void => {}
    const start = (release: () => void): void => {
      if (closed) {
        release()
        return
      }
      const made = contact(way, webSerial(navigator.serial), ready.image)
      const stop = made.subscribe(() => {
        setView(made.view())
        if (made.view().phase === 'sent') release()
      })
      setFlow(made)
      setView(made.view())
      end = () => {
        stop()
        made.dispose()
        release()
      }
    }
    takeTab(window as unknown as LockEnvironment).then(start, (error: unknown) => setRefused(error instanceof Stop && error.code === 'E_TAB' ? 'taken' : 'unready'))
    return () => {
      closed = true
      end()
    }
  }, [way, ready])
  return { flow, view, refused }
}

const Live = (props: { way: Way; ready: Extract<Offer, { kind: 'ready' }>; onExpert: () => void }): JSX.Element | null => {
  const { t } = useLang()
  const [help, setHelp] = useHelp()
  const { flow, view, refused } = useContact(props.way, props.ready)
  const phase = view?.phase
  const shown = useRef(phase)
  useEffect(() => {
    const before = shown.current
    shown.current = phase
    if (!before || !phase || before === phase || !movesFocus(phase)) return
    window.scrollTo(0, 0)
    document.getElementById('stage-title')?.focus({ preventScroll: true })
  }, [phase])
  if (refused) {
    return (
      <Frame stage={1} pill={null} onExpert={null} help={help} setHelp={setHelp} questions={WEB_QUESTIONS}>
        <Card title={t(`web.${refused}.title`)}>
          <p>{t(`web.${refused}.text`)}</p>
          {refused === 'unready' ? <Primary onClick={() => location.reload()}>{t('web.unready.button')}</Primary> : null}
        </Card>
      </Frame>
    )
  }
  if (!flow || !view) return null
  const stage = view.phase === 'check' ? 1 : 2
  return (
    <Frame stage={stage} pill={view.phase === 'sending' && view.done > 0 ? 'connected' : null} onExpert={props.onExpert} help={help} setHelp={setHelp} questions={WEB_QUESTIONS} says={beatOf(view, t)}>
      <ContactScreen view={view} way={props.way} flow={flow} stage={stage} />
      {view.fault ? <Details lines={[t('error.code', { code: view.fault.code }), view.fault.text]} /> : null}
    </Frame>
  )
}

const Offered = (props: { machine: Capabilities; onExpert: () => void }): JSX.Element | null => {
  const { t } = useLang()
  const [help, setHelp] = useHelp()
  const offered = useMemo(() => offer(plan, bundledRelease()), [])
  const way = contactWay(props.machine)
  if (offered.kind === 'ready' && way) return <Live way={way} ready={offered} onExpert={props.onExpert} />
  return (
    <Frame stage={1} pill={null} onExpert={props.onExpert} help={help} setHelp={setHelp} questions={WEB_QUESTIONS}>
      {offered.kind === 'none' ? (
        <Card title={t('web.none.title')}>
          <p>{t('web.none.text')}</p>
          <Art powered light="idle" />
        </Card>
      ) : offered.kind === 'refused' ? (
        <>
          <Card title={t('web.refused.title')}>
            <p role="alert">{t('web.refused.text')}</p>
          </Card>
          <Details lines={[t('error.code', { code: offered.code }), offered.text]} />
        </>
      ) : (
        <Card title={t('web.cannot.title')}>
          <p>{t(!props.machine.secure ? 'web.cannot.insecure' : props.machine.mobile ? 'web.cannot.phone' : 'web.cannot.text')}</p>
        </Card>
      )}
    </Frame>
  )
}

export const FirstContact = (props: { machine: Capabilities; onExpert: () => void }): JSX.Element => {
  const [asking, setAsking] = useState(false)
  return (
    <>
      <Offered machine={props.machine} onExpert={() => setAsking(true)} />
      {asking ? <ExpertConfirm demo={false} onConfirm={props.onExpert} onCancel={() => setAsking(false)} /> : null}
    </>
  )
}

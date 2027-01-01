import type { ComponentChildren, JSX } from 'preact'
import { useEffect, useRef, useState } from 'preact/hooks'
import type { PlugWhy, Stage } from '../../core/backend'
import { REST_SECONDS, type Contact, type Miss, type Phase, type View, type Way } from '../../core/contact'
import type { Capabilities } from '../../host/types'
import { percent } from '../format'
import { useLang, type Key } from '../lang'
import { Countdown, Echo, type Light } from './art'
import { Card } from './frame'
import { WEB_WHY } from './keys'

const FIREFOX_AFTER = 3

const MISSED: Record<Miss, Key> = {
  gone: 'web.missed.gone',
  late: 'web.missed.late',
  blocked: 'web.missed.blocked',
  busy: 'web.missed.busy',
  failed: 'web.missed.failed',
  silent: 'web.missed.silent',
}

const TITLES: Record<Exclude<Phase, 'asking'>, Key> = {
  check: 'web.check.title',
  off: 'web.off.title',
  rest: 'web.rest.title',
  ready: 'web.ready.title',
  count: 'web.count.title',
  click: 'web.click.title',
  hold: 'web.hold.title',
  pick: 'web.pick.title',
  closed: 'web.closed.title',
  plug: 'web.plug.title',
  sending: 'web.sending.title',
  missed: 'web.missed.title',
  help: 'web.help.title',
  forgotten: 'web.forgotten.title',
  sent: 'web.sent.title',
}

const titleOf = (phase: Phase, way: Way): Key => (phase !== 'asking' ? TITLES[phase] : way === 'countin' ? 'web.answer.title' : 'web.plugNow.title')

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

export const Art = (props: { powered: boolean; light: Light }): JSX.Element => <Echo plain powered={props.powered} light={props.light} />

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

const Technique = (props: { once: boolean }): JSX.Element => {
  const { t } = useLang()
  return (
    <ol>
      <li>{t('web.plugNow.mouse')}</li>
      <li>{t('web.plugNow.enter')}</li>
      <li>{t(props.once ? 'web.plugNow.end' : 'web.plugNow.miss')}</li>
    </ol>
  )
}

const Off = (props: { why: PlugWhy; flow: Contact }): JSX.Element => {
  const { t } = useLang()
  const [pressed, setPressed] = useState(false)
  const gone = (): void => {
    setPressed(true)
    props.flow.unplugged()
  }
  return (
    <>
      <p class="why">{t(WEB_WHY[props.why])}</p>
      <p>{t('web.off.text')}</p>
      <Art powered light="idle" />
      <Primary onClick={gone}>{t('web.off.button')}</Primary>
      <p class="hint" role="status">
        {pressed ? t('web.off.still') : ''}
      </p>
    </>
  )
}

export const ContactScreen = (props: { view: View; way: Way; flow: Contact; stage: Stage; why: PlugWhy; written: boolean }): JSX.Element => {
  const { t, n } = useLang()
  const { view, way, flow } = props
  const step = t('flow.step', { number: props.stage })
  const title = t(titleOf(view.phase, way))
  const once = props.why !== 'connect'
  const only = once ? <p class="notice">{t(props.written ? 'web.once.written' : 'web.once.clean')}</p> : null
  const beat = view.beat === 0 ? t('web.count.now') : String(view.beat)
  const firefox = way === 'dialog' && view.misses >= FIREFOX_AFTER ? <p>{t('web.missed.firefox')}</p> : null
  switch (view.phase) {
    case 'check':
      return (
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.check.text')}</p>
          <Art powered light="idle" />
          <Primary onClick={flow.begin}>{t('web.check.button')}</Primary>
        </Step>
      )
    case 'off':
      return (
        <Step view={view} eyebrow={step} title={title}>
          <Off why={props.why} flow={flow} />
        </Step>
      )
    case 'rest':
      return (
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.rest.text')}</p>
          <div class="timer">
            <Countdown seconds={view.seconds} total={REST_SECONDS} />
            <p class="offscreen">{n('plug.remaining', view.seconds)}</p>
          </div>
        </Step>
      )
    case 'ready':
      return (
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.ready.text')}</p>
          {only}
          <Art powered={false} light="off" />
          <Primary onClick={flow.count}>{t('web.ready.button')}</Primary>
        </Step>
      )
    case 'count':
      return (
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.count.text')}</p>
          <p class="beat" aria-hidden="true">
            {beat}
          </p>
        </Step>
      )
    case 'click':
      return (
        <Step view={view} eyebrow={step} title={title}>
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
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.hold.text')}</p>
          <progress class="meter" aria-label={title} />
        </Step>
      )
    case 'pick':
      return (
        <Step view={view} eyebrow={step} title={title}>
          <p>
            {t('web.pick.text')}
            {once ? '' : ` ${t('web.pick.again')}`}
          </p>
          {only}
          <Technique once={once} />
          <Primary onClick={flow.pick}>{t('web.pick.button')}</Primary>
        </Step>
      )
    case 'asking':
      return way === 'countin' ? (
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.answer.text')}</p>
          <p class="keep">{t('web.answer.addon')}</p>
        </Step>
      ) : (
        <Step view={view} eyebrow={step} title={title} below>
          <p>{t('web.plugNow.text')}</p>
          <Technique once={once} />
        </Step>
      )
    case 'closed':
      return (
        <Step view={view} eyebrow={step} title={title}>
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
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.plug.text')}</p>
          {only}
          <Art powered={false} light="off" />
          {once ? (
            <p class="keep">{t('web.plug.end')}</p>
          ) : (
            <div class="act">
              <button type="button" class="button big" onClick={flow.nothing}>
                {t('web.plug.nothing')}
              </button>
            </div>
          )}
        </Step>
      )
    case 'sending':
      return (
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.sending.text')}</p>
          <Art powered light="busy" />
          <progress class="meter" max={view.total} value={view.done} aria-label={title} />
          <p class="share" aria-hidden="true">
            {t('work.percent', { percent: percent(view.done, view.total) })}
          </p>
        </Step>
      )
    case 'missed':
      return (
        <Step view={view} eyebrow={step} title={title}>
          <p>{t(MISSED[view.miss ?? 'failed'])}</p>
          <p class="keep">{t(view.miss === 'failed' ? 'web.missed.partly' : 'web.missed.calm')}</p>
          <Primary onClick={flow.again}>{t('web.missed.button')}</Primary>
          {firefox}
        </Step>
      )
    case 'help':
      return (
        <Step view={view} eyebrow={step} title={title}>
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
        <Step view={view} eyebrow={step} title={title}>
          <p>{t('web.forgotten.text')}</p>
          <p class="keep">{t('web.missed.calm')}</p>
          <Primary onClick={flow.again}>{t('web.forgotten.button')}</Primary>
          {firefox}
        </Step>
      )
    case 'sent':
      return <Sent view={view} eyebrow={step} title={title} />
  }
}

const Sent = ({ view, eyebrow, title }: { view: View; eyebrow: string; title: string }): JSX.Element => {
  const { t } = useLang()
  return (
    <Step view={view} eyebrow={eyebrow} title={title}>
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

export const sayOf = (view: View, way: Way, t: ReturnType<typeof useLang>['t']): string => {
  if (view.phase !== 'count') return t(titleOf(view.phase, way))
  return view.beat === 0 ? t('web.count.now') : String(view.beat)
}

export const wayOf = ({ browser }: Pick<Capabilities, 'browser'>): Way => (browser === 'firefox' ? 'countin' : 'dialog')

export const movesFocus = (phase: View['phase'] | undefined): boolean => phase !== 'click' && phase !== 'closed'

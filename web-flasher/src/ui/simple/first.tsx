import type { JSX } from 'preact'
import { useEffect, useMemo, useState } from 'preact/hooks'
import type { Snapshot } from '../../core/backend'
import type { Way } from '../../core/contact'
import { plan } from '../../core/plan'
import { offer } from '../../core/release'
import type { WebClient } from '../../core/web/parts'
import { contactWay } from '../../host/capabilities'
import { keepAwake, type LockEnvironment } from '../../host/guard'
import { bundledRelease } from '../../host/release'
import type { Capabilities } from '../../host/types'
import { openInstaller } from '../../host/web'
import { useLang } from '../lang'
import { Art } from './contact'
import { ExpertConfirm } from './dialog'
import { Card, Details, Frame, useHelp } from './frame'
import { WEB_QUESTIONS } from './keys'
import { SimpleSession } from './session'

const Live = (props: { way: Way; machine: Capabilities; onExpert: () => void }): JSX.Element | null => {
  const { t } = useLang()
  const [help, setHelp] = useHelp()
  const [client, setClient] = useState<WebClient | null>(null)
  const [snap, setSnap] = useState<Snapshot | null>(null)
  useEffect(() => {
    const made = openInstaller(props.way, bundledRelease())
    const stop = made.subscribe(() => setSnap(made.snapshot()))
    const awake = keepAwake(window as unknown as LockEnvironment)
    setSnap(made.snapshot())
    setClient(made)
    return () => {
      stop()
      awake()
      void made.close()
    }
  }, [props.way])
  if (!client || !snap?.simple) return null
  if (snap.simple.problem?.code === 'E_TAB' && snap.simple.screen === 'check') {
    return (
      <Frame stage={1} pill={null} onExpert={null} help={help} setHelp={setHelp} questions={WEB_QUESTIONS}>
        <Card title={t('web.taken.title')}>
          <p>{t('web.taken.text')}</p>
        </Card>
      </Frame>
    )
  }
  return <SimpleSession client={client} snap={snap} simple={snap.simple} lost={null} machine={props.machine} onExpert={props.onExpert} />
}

const Offered = (props: { machine: Capabilities; leave: () => void; onExpert: () => void }): JSX.Element | null => {
  const { t } = useLang()
  const [help, setHelp] = useHelp()
  const offered = useMemo(() => offer(plan, bundledRelease()), [])
  const way = contactWay(props.machine)
  if (offered.kind === 'ready' && way) return <Live way={way} machine={props.machine} onExpert={props.leave} />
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
      <Offered machine={props.machine} leave={props.onExpert} onExpert={() => setAsking(true)} />
      {asking ? <ExpertConfirm demo={false} onConfirm={props.onExpert} onCancel={() => setAsking(false)} /> : null}
    </>
  )
}

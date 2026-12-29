import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import type { Problem } from '../hooks'
import { useLang } from '../lang'
import { Echo } from './art'
import { ExpertConfirm } from './dialog'
import { Card, Details, Frame, useHelp } from './frame'

export type Before = { kind: 'none' } | { kind: 'connecting' } | { kind: 'gone' } | { kind: 'failed'; problem: Problem }

export const Entry = (props: { state: Before; onExpert: () => void }): JSX.Element => {
  const { t } = useLang()
  const [help, setHelp] = useHelp()
  const [asking, setAsking] = useState(false)
  const { state } = props
  const mayLeave = state.kind !== 'connecting'
  return (
    <Frame stage={1} pill={null} onExpert={mayLeave ? () => setAsking(true) : null} help={help} setHelp={setHelp}>
      {state.kind === 'none' ? (
        <Card title={t('noProgram.title')}>
          <p>{t('noProgram.text')}</p>
          <Echo powered light="idle" />
        </Card>
      ) : state.kind === 'connecting' ? (
        <Card title={t('connecting.title')}>
          <p role="status">{t('connecting.text')}</p>
          <progress class="meter" aria-label={t('connecting.title')} />
        </Card>
      ) : state.kind === 'gone' ? (
        <Card title={t('gone.title')}>
          <p>{t('gone.text')}</p>
        </Card>
      ) : state.problem.code === 'E_TAB' ? (
        <>
          <Card title={t('gone.tab.title')}>
            <p role="alert">{t('gone.tab.text')}</p>
          </Card>
          <Details lines={[t('error.code', { code: state.problem.code })]} />
        </>
      ) : (
        <>
          <Card title={t('failed.title')}>
            <div role="alert">
              <p>{t(state.problem.code === 'E_CODE' ? 'failed.code' : 'failed.other')}</p>
              <p>{t('gone.text')}</p>
            </div>
          </Card>
          <Details lines={[t('error.code', { code: state.problem.code })]} />
        </>
      )}
      {asking && mayLeave ? <ExpertConfirm demo={false} onConfirm={props.onExpert} onCancel={() => setAsking(false)} /> : null}
    </Frame>
  )
}

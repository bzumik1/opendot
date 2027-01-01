import type { JSX, TargetedEvent } from 'preact'
import type { Simple, SimpleDo } from '../../core/backend'
import { chosenFile } from '../../host/chosen'
import { useLang } from '../lang'
import { Echo } from './art'
import { Card } from './frame'

export interface WebProps {
  simple: Simple
  busy: boolean
  send: (action: SimpleDo) => void
}

const useStep = (simple: Simple): string => useLang().t('flow.step', { number: simple.stage })

export const Allow = ({ simple, busy, send }: WebProps): JSX.Element => {
  const { t } = useLang()
  return (
    <Card eyebrow={useStep(simple)} title={t('allow.title')}>
      <p>{t(simple.web?.allow === 'opendot' ? 'allow.installed' : 'allow.text')}</p>
      <Echo plain powered light="idle" />
      <p>
        {t('allow.how')} {t(simple.web?.allow === 'opendot' ? 'allow.endInstalled' : 'allow.end')}
      </p>
      <div class="act">
        <button type="button" class="button primary big" disabled={busy} onClick={() => send({ go: 'allow' })}>
          {t('allow.button')}
        </button>
      </div>
      <p class="keep">{t('work.calm')}</p>
    </Card>
  )
}

export const Save = ({ simple, busy, send }: WebProps): JSX.Element => {
  const { t } = useLang()
  return (
    <Card eyebrow={useStep(simple)} title={t('save.title')}>
      <p>{t('save.text')}</p>
      <p>{t('save.secret')}</p>
      <div class="act">
        <button type="button" class="button primary big" disabled={busy} onClick={() => send({ go: 'save' })}>
          {t('save.button')}
        </button>
      </div>
    </Card>
  )
}

export const Show = ({ simple, busy, send }: WebProps): JSX.Element => {
  const { t } = useLang()
  const chosen = (event: TargetedEvent<HTMLInputElement>): void => {
    if (event.currentTarget.files?.length !== 1) return
    send({ go: 'show', file: chosenFile(event) })
    event.currentTarget.value = ''
  }
  return (
    <Card eyebrow={useStep(simple)} title={t('show.title')}>
      <p>{t('show.text')}</p>
      <p class="notice">{t('show.next')}</p>
      <div class="act">
        <label class="button primary big file" aria-disabled={busy}>
          {t('show.button')}
          <input type="file" class="offscreen" accept=".tar" disabled={busy} onChange={chosen} />
        </label>
        <button type="button" class="link" disabled={busy} onClick={() => send({ go: 'save' })}>
          {t('show.again')}
        </button>
      </div>
    </Card>
  )
}

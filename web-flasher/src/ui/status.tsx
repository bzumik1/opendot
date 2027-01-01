import type { JSX } from 'preact'
import { stepAt, writesOf } from '../core/plan'
import { UNNAMED } from '../core/ubi'
import { Button, Progress } from './kit'
import { size, percent } from './format'
import { useApp, useSpeed, useThrottled, type Problem } from './hooks'
import { t } from './text'

export const Danger = (): JSX.Element | null => {
  const { snap } = useApp()
  const busy = snap.busy
  if (snap.started && !busy && snap.link === 'serial') {
    return (
      <div class="danger" role="alert">
        <p class="danger-title">{t.danger.title}</p>
        <p>{t.danger.open}</p>
      </div>
    )
  }
  if (!busy?.danger) return null
  return (
    <div class="danger" role="alert">
      <p class="danger-title">{t.danger.title}</p>
      <p>{t.danger.text}</p>
      <p class="danger-command">
        {t.danger.command} {busy.label}
      </p>
      {busy.total > 0 ? <progress max={busy.total} value={busy.done} aria-label={busy.label} /> : <progress aria-label={busy.label} />}
    </div>
  )
}

export const Working = (): JSX.Element => {
  const { snap } = useApp()
  const busy = snap.busy
  const rate = useSpeed(busy && !busy.danger && busy.total > 0 ? busy.label : null, busy?.done ?? 0)
  const spoken = useThrottled(busy ? `${busy.label}${busy.total > 0 ? `, ${percent(busy.done, busy.total)} %` : ''}` : '', 8000)
  const bytes = busy !== null && busy.total >= 1048576
  let detail: string | undefined
  if (busy && busy.total > 0 && !busy.danger) {
    const base = bytes
      ? t.backup.progress(size(busy.done), size(busy.total), percent(busy.done, busy.total))
      : `${percent(busy.done, busy.total)} %`
    const eta = rate ? t.backup.eta(Math.round((busy.total - busy.done) / rate / 60)) : bytes && busy.done > 0 ? t.backup.measuring : ''
    detail = eta ? `${base}. ${eta}.` : base
  }
  return (
    <div class="working">
      <div class="offscreen" role="status" aria-live="polite">
        {busy ? spoken : ''}
      </div>
      {busy && !busy.danger ? <Progress label={busy.label} done={busy.done} total={busy.total} detail={detail} /> : null}
    </div>
  )
}

export const ErrorBox = (props: { problem: Problem | null; position: number; pair: boolean; rollback: boolean; started: boolean }): JSX.Element | null => {
  const { problem } = props
  if (!problem) return null
  const step = stepAt(props.position, props.pair)
  const uboot = props.started && problem.code !== 'E_CONFIRM' && (props.rollback ? /uboot/.test(problem.text) : writesOf(step).some((volume) => volume.startsWith('uboot_')))
  const unnamed = problem.code === 'E_UNCERTAIN' && problem.text.includes(UNNAMED)
  const next = uboot ? t.error.torn : unnamed ? t.error.unnamed : (t.error.byCode[problem.code] ?? t.error.default)
  return (
    <div class="error" role="alert">
      <p class="error-title">{t.error.title}</p>
      <p>{problem.text}</p>
      <p class="help">
        {t.error.code}: <code>{problem.code}</code>
      </p>
      <p>
        <strong>{t.error.next}.</strong> {next}
      </p>
    </div>
  )
}

export const Lost = (props: { text: string }): JSX.Element => (
  <div class="error" role="alert">
    <p class="error-title">{t.error.lost}</p>
    <p>{props.text}</p>
    <p>{t.error.taken}</p>
    <Button primary onClick={() => location.reload()}>
      {t.error.reload}
    </Button>
  </div>
)

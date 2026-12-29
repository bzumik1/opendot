import type { JSX } from 'preact'
import { useApp } from './hooks'
import { t } from './text'

const Picture = (): JSX.Element => (
  <svg class="wiring" viewBox="0 0 520 150" role="img" aria-label={t.wiring.picture}>
    <rect class="device" x="6" y="22" width="150" height="66" rx="8" />
    <path class="device" d="M0 100h162l-10 14H10z" />
    <text x="81" y="60">
      {t.wiring.computer}
    </text>
    <path class="cable" d="M164 56h196" />
    <text class="small" x="262" y="44">
      {t.wiring.data}
    </text>
    <circle class="device" cx="432" cy="56" r="50" />
    <circle class="port" cx="382" cy="56" r="6" />
    <text x="432" y="54">
      {t.wiring.echo}
    </text>
    <text class="small" x="432" y="72">
      {t.wiring.service}
    </text>
    <path class="cable power" d="M432 106v26H300" />
    <text class="small end" x="292" y="137">
      {t.wiring.power}
    </text>
  </svg>
)

export const Seen = (): JSX.Element => {
  const { seen } = useApp().snap
  return (
    <p class="seen" data-seen={seen ?? 'unknown'} role="status">
      <span class="dot" aria-hidden="true" />
      {t.wiring.seen[seen ?? 'unknown']}
    </p>
  )
}

export const Wiring = (props: { open?: boolean }): JSX.Element => (
  <details class="wiring-help" open={props.open}>
    <summary>{t.wiring.title}</summary>
    <Picture />
    <ol class="steps">
      {t.wiring.steps.map((step) => (
        <li key={step}>{step}</li>
      ))}
    </ol>
    <p class="help">{t.wiring.ids}</p>
  </details>
)

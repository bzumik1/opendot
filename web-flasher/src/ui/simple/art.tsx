import type { JSX } from 'preact'
import { useId } from 'preact/hooks'
import { useLang, type Key } from '../lang'

export type Light = 'off' | 'idle' | 'busy' | 'found' | 'done' | 'alarm'

export const Mark = (): JSX.Element => (
  <svg class="mark" viewBox="0 0 32 32" aria-hidden="true">
    <circle cx="16" cy="15" r="12" />
    <path d="M7 23.500a14 5 0 0 0 18 0" />
  </svg>
)

export const Echo = (props: { powered: boolean; light: Light; plain?: boolean }): JSX.Element => {
  const { t } = useLang()
  const id = useId()
  const label: Key = props.plain
    ? !props.powered ? 'art.plainOff' : 'art.plainOn'
    : !props.powered ? 'art.off' : props.light === 'done' ? 'art.done' : 'art.on'
  return (
    <svg class="echo" data-light={props.light} data-powered={props.powered ? 'yes' : 'no'} viewBox="0 0 360 172" role="img" aria-label={t(label)}>
      <defs>
        <radialGradient id={`${id}-body`} cx="0.38" cy="0.3" r="0.8">
          <stop class="shine" offset="0" />
          <stop class="shade" offset="1" />
        </radialGradient>
      </defs>
      <path class="cord power" d={props.powered ? 'M130 112C100 134 92 92 62 92' : 'M130 112C108 130 106 118 92 114'} />
      <g class="outlet">
        <rect x="22" y="72" width="28" height="40" rx="5" />
        <path d="M32 85v5M40 85v5" />
      </g>
      <g class={props.powered ? 'plug in' : 'plug'} transform={props.powered ? 'translate(50 82)' : 'translate(72 104)'}>
        <rect x="0" y="0" width="16" height="20" rx="4" />
      </g>
      <path class="cord usb" d="M230 112C262 136 266 92 296 92" />
      <g class="computer">
        <rect x="296" y="70" width="46" height="32" rx="3" />
        <path d="M289 109h60" />
      </g>
      <ellipse class="floor" cx="180" cy="142" rx="62" ry="6" />
      <path class="body" fill={`url(#${id}-body)`} d="M145 134C128 122 118 104 118 82C118 47 146 20 180 20S242 47 242 82C242 104 232 122 215 134C196 141 164 141 145 134Z" />
      <g class="buttons">
        <circle cx="163" cy="40" r="3" />
        <circle cx="180" cy="36" r="3" />
        <circle cx="197" cy="40" r="3" />
      </g>
      <path class="ring-base" d="M135 123C160 136 200 136 225 123" />
      <path class="ring" d="M135 123C160 136 200 136 225 123" pathLength="100" />
      <text x="36" y="134">
        {t('art.power')}
      </text>
      <text x="319" y="134">
        {t(props.plain ? 'art.computer' : 'art.usb')}
      </text>
    </svg>
  )
}

export const Countdown = (props: { seconds: number; total: number }): JSX.Element => {
  const round = 2 * Math.PI * 52
  const left = Math.max(0, Math.min(1, props.seconds / props.total))
  return (
    <svg class="countdown" viewBox="0 0 120 120" aria-hidden="true">
      <circle class="track" cx="60" cy="60" r="52" />
      <circle class="left" cx="60" cy="60" r="52" transform="rotate(-90 60 60)" stroke-dasharray={`${round * left} ${round}`} />
      <text x="60" y="60">
        {props.seconds}
      </text>
    </svg>
  )
}

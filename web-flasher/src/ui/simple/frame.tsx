import type { ComponentChildren, JSX } from 'preact'
import { useEffect, useRef, useState } from 'preact/hooks'
import type { Stage } from '../../core/backend'
import { languages, useLang } from '../lang'
import { Mark } from './art'
import { Dialog } from './dialog'
import { QUESTIONS, STAGES, type Entry, type Question } from './keys'

export type Pill = 'connected' | 'waiting' | 'lost' | 'demo'
export type HelpAt = Entry | 'all' | null

const Languages = (): JSX.Element => {
  const { code, set, t } = useLang()
  return (
    <div class="languages" role="group" aria-label={t('language.choose')}>
      {Object.entries(languages).map(([key, tree]) => {
        const own = tree.language as Record<string, string>
        return (
          <button key={key} type="button" lang={key} aria-pressed={key === code} aria-label={`${own.short}, ${own.name}`} onClick={() => set(key)}>
            {own.short}
          </button>
        )
      })}
    </div>
  )
}

const Flow = (props: { stage: Stage; complete: boolean }): JSX.Element => {
  const { t } = useLang()
  return (
    <nav aria-label={t('flow.label')}>
      <ol class="flow">
        {([1, 2, 3, 4] as const).map((number) => {
          const mark = props.complete || number < props.stage ? 'done' : number === props.stage ? 'current' : 'later'
          return (
            <li key={number} data-step={number} data-mark={mark} aria-current={mark === 'current' ? 'step' : undefined}>
              <span class="square" aria-hidden="true">
                {mark === 'done' ? '✓' : number}
              </span>
              <span class="label">{t(STAGES[number])}</span>
              <span class="offscreen"> ({t(mark === 'done' ? 'flow.done' : mark === 'current' ? 'flow.current' : 'flow.later')})</span>
            </li>
          )
        })}
      </ol>
    </nav>
  )
}

const Help = (props: { at: Entry | 'all'; questions: Question[]; onClose: () => void }): JSX.Element => {
  const { t } = useLang()
  const chosen = useRef<HTMLElement | null>(null)
  useEffect(() => chosen.current?.focus(), [])
  return (
    <Dialog title={t('help.title')} onClose={props.onClose} class="drawer">
      {props.questions.map(({ id, q, a }) => (
        <details key={id} data-entry={id} open={id === props.at ? true : undefined}>
          <summary ref={id === props.at ? (node) => void (chosen.current = node) : undefined}>{t(q)}</summary>
          <p>{t(a)}</p>
        </details>
      ))}
      <div class="row end">
        <button type="button" class="button" onClick={props.onClose}>
          {t('help.close')}
        </button>
      </div>
    </Dialog>
  )
}

export const Frame = (props: {
  stage: Stage | null
  complete?: boolean
  pill: Pill | null
  onExpert: (() => void) | null
  restore?: (() => void) | null
  help: HelpAt
  setHelp: (at: HelpAt) => void
  questions?: Question[]
  says?: string
  children: ComponentChildren
}): JSX.Element => {
  const { t } = useLang()
  return (
    <div class="simple">
      <a class="skip" href="#main">
        {t('app.skip')}
      </a>
      <header class="bar">
        <div class="brand">
          <Mark />
          <h1>{t('app.name')}</h1>
        </div>
        {props.pill ? (
          <p class="pill" data-state={props.pill}>
            <span class="dot" aria-hidden="true" />
            {t(`pill.${props.pill}`)}
          </p>
        ) : null}
        <div class="tools">
          <Languages />
          {props.onExpert ? (
            <button type="button" class="quiet" onClick={props.onExpert}>
              {t('app.expert')}
            </button>
          ) : null}
          <button type="button" class="quiet" onClick={() => props.setHelp('all')}>
            {t('app.help')}
          </button>
        </div>
        {props.restore ? (
          <div class="subbar">
            <button type="button" class="link" onClick={props.restore}>
              {t('app.restore')}
            </button>
          </div>
        ) : null}
      </header>
      <div class="column">
        {props.stage ? <Flow stage={props.stage} complete={props.complete ?? false} /> : null}
        <main id="main">{props.children}</main>
      </div>
      {props.help ? <Help at={props.help} questions={props.questions ?? QUESTIONS} onClose={() => props.setHelp(null)} /> : null}
      <p class="offscreen" role="status" id="says">
        {props.says ?? ''}
      </p>
      <footer class="offscreen">{t('app.title')}</footer>
    </div>
  )
}

export const Details = (props: { lines: string[] }): JSX.Element => {
  const { t } = useLang()
  return (
    <details class="technical">
      <summary>{t('details.title')}</summary>
      <pre tabIndex={0} aria-label={t('details.title')}>
        {props.lines.length > 0 ? props.lines.join('\n') : t('details.empty')}
      </pre>
    </details>
  )
}

export const Card = (props: { eyebrow?: string; title: string; below?: boolean; children: ComponentChildren }): JSX.Element => (
  <section class={props.below ? 'card-step below' : 'card-step'} aria-labelledby="stage-title">
    {props.eyebrow ? <p class="eyebrow">{props.eyebrow}</p> : null}
    <h2 id="stage-title" tabIndex={-1}>
      {props.title}
    </h2>
    {props.children}
  </section>
)

export const useHelp = (): [HelpAt, (at: HelpAt) => void] => useState<HelpAt>(null)

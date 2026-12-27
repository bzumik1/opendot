import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import type { Snapshot } from '../core/backend'
import { plan, type Step } from '../core/plan'
import { Button, FilePick, Field, Heading } from './kit'
import { errorOf } from './format'
import { useApp } from './hooks'
import { t } from './text'

export const Backup = (): JSX.Element => {
  const { snap, run, busy } = useApp()
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.backup.title}</Heading>
      <p>{t.backup.intro}</p>
      {snap.stamped === 'reported' ? <p class="warning">{t.stamped.reported}</p> : null}
      <p class="help">{t.backup.resume}</p>
      <Button primary disabled={busy} onClick={() => void run({ type: 'step', at: snap.at, input: {} })}>
        {t.backup.start}
      </Button>
    </section>
  )
}

const Stamped = (props: { label: string; sequence: number }): JSX.Element => (
  <section class="panel" aria-labelledby="stage-title">
    <Heading>{t.stamped.title}</Heading>
    <p class="note">{t.stamped.found(props.label, props.sequence)}</p>
    <p>{t.stamped.why}</p>
    <h3>{t.stamped.doneTitle}</h3>
    <p>{t.stamped.done}</p>
    <h3>{t.stamped.nextTitle}</h3>
    <ol class="steps">
      {t.stamped.next.map((line) => (
        <li key={line}>{line}</li>
      ))}
    </ol>
    <p>{t.stamped.leave}</p>
  </section>
)

export const CopyB = (): JSX.Element => (
  <section class="panel" aria-labelledby="stage-title">
    <Heading>{t.copyB.title}</Heading>
    <p>{t.copyB.why}</p>
    <h3>{t.stamped.doneTitle}</h3>
    <p>{t.stamped.done}</p>
    <p>{t.stamped.leave}</p>
  </section>
)

export const Extract = (): JSX.Element => {
  const { snap, run, busy } = useApp()
  if (snap.stamped !== null && snap.stamped !== 'reported') return <Stamped {...snap.stamped} />
  if (snap.error?.code === 'E_BL2') return <CopyB />
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.backup.extractTitle}</Heading>
      <p>{t.backup.extractIntro}</p>
      <Button primary disabled={busy} onClick={() => void run({ type: 'step', at: snap.at, input: {} })}>
        {t.backup.extract}
      </Button>
    </section>
  )
}

const ChooseSecond = (): JSX.Element | null => {
  const { session, busy, fail } = useApp()
  const { chooseSecond } = session
  if (!chooseSecond) return null
  const choose = (): void => {
    fail(null)
    chooseSecond().catch((error: unknown) => fail(errorOf(error)))
  }
  return (
    <Button disabled={busy} onClick={choose}>
      {t.backup.copyChoose}
    </Button>
  )
}

const OneCopy = (props: { title: string; decline?: boolean }): JSX.Element => {
  const { snap, run, busy } = useApp()
  const [phrase, setPhrase] = useState('')
  return (
    <details>
      <summary>{props.title}</summary>
      <p>{t.backup.copyWarn}</p>
      <Field label={t.backup.copyPhrase} value={phrase} onInput={setPhrase} />
      <Button
        disabled={busy || phrase !== 'ONE COPY'}
        onClick={() => void run(props.decline ? { type: 'decline', at: snap.at, phrase } : { type: 'step', at: snap.at, input: { phrase } })}
      >
        {t.backup.copyGo}
      </Button>
    </details>
  )
}

export const Copy = (): JSX.Element => {
  const { snap, run, busy } = useApp()
  const second = snap.second
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.backup.copyTitle}</Heading>
      <p>{t.backup.copyIntro}</p>
      <ChooseSecond />
      {second ? <p class="ok">{t.backup.copyChosen(second)}</p> : null}
      <Button primary disabled={busy || !second} onClick={() => void run({ type: 'step', at: snap.at, input: {} })}>
        {t.backup.copyMake}
      </Button>
      <OneCopy title={t.backup.copyWithout} />
    </section>
  )
}

const provisionAt = plan.forward.findIndex((step) => step.kind === 'provision')

export const asksForSecond = (snap: Pick<Snapshot, 'mirror' | 'barred'>): boolean => snap.mirror === 'lost' && !snap.barred

export const SecondLost = (props: { step: Step }): JSX.Element | null => {
  const { snap, session } = useApp()
  if (!asksForSecond(snap)) return null
  const gated = ['attach', 'presave', 'provision'].includes(props.step.kind) && snap.position <= provisionAt
  return (
    <section class="panel" aria-labelledby="second-title">
      <h3 id="second-title">{t.backup.secondTitle}</h3>
      <p>{session.chooseSecond ? t.backup.secondText : t.backup.secondCompanion}</p>
      <ChooseSecond />
      {snap.position > provisionAt ? <p class="help">{t.backup.secondLater}</p> : null}
      {gated ? <OneCopy title={t.backup.secondWithout} decline /> : null}
    </section>
  )
}

export const Unconfirmed = (): JSX.Element | null => {
  const { snap, session, busy } = useApp()
  const [result, setResult] = useState<{ accepted: number; refused: string[] } | null>(null)
  if (!session.confirmFiles) return null
  const notKept = snap.kept ? null : <p class="warning">{t.backup.notKept}</p>
  if (snap.unconfirmed.length === 0) {
    if (!session.saveJournal || !(snap.canRollback || snap.mode === 'rollback')) return notKept
    return (
      <section class="panel" aria-labelledby="journal-title">
        <h3 id="journal-title">{t.backup.journalTitle}</h3>
        {notKept}
        <p>{t.backup.journalText}</p>
        <Button disabled={busy} onClick={session.saveJournal}>
          {t.backup.journalSave}
        </Button>
      </section>
    )
  }
  const confirm = session.confirmFiles
  return (
    <section class="panel" aria-labelledby="unconfirmed-title">
      <h3 id="unconfirmed-title">{t.backup.unconfirmedTitle}</h3>
      {notKept}
      <p>{t.backup.unconfirmedText}</p>
      <ul class="files">
        {snap.unconfirmed.slice(0, 12).map((path) => (
          <li key={path}>{path}</li>
        ))}
        {snap.unconfirmed.length > 12 ? <li>… {snap.unconfirmed.length - 12}</li> : null}
      </ul>
      <FilePick
        label={t.backup.unconfirmedChoose}
        multiple
        disabled={busy}
        onFiles={(files) => void confirm(files).then(setResult)}
      />
      {session.offerAgain ? (
        <>
          <p class="help">{t.backup.offerAgainText}</p>
          <Button disabled={busy} onClick={session.offerAgain}>
            {t.backup.offerAgain}
          </Button>
        </>
      ) : null}
      {result ? (
        <div role="status">
          <p>{t.backup.unconfirmedResult(result.accepted, result.refused.length)}</p>
          {result.refused.length > 0 ? (
            <>
              <p>{t.backup.refused}</p>
              <ul class="files">
                {result.refused.map((path) => (
                  <li key={path}>{path}</li>
                ))}
              </ul>
            </>
          ) : null}
        </div>
      ) : null}
    </section>
  )
}

export const backupKind = (step: Step): JSX.Element | null => {
  if (step.kind === 'backup') return <Backup />
  if (step.kind === 'extract') return <Extract />
  if (step.kind === 'copy') return <Copy />
  return null
}

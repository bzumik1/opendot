import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import type { Step } from '../core/plan'
import { Button, FilePick, Field, Heading } from './kit'
import { useApp } from './hooks'
import { t } from './text'

export const Backup = (): JSX.Element => {
  const { snap, run, busy } = useApp()
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.backup.title}</Heading>
      <p>{t.backup.intro}</p>
      <p class="help">{t.backup.resume}</p>
      <Button primary disabled={busy} onClick={() => void run({ type: 'step', at: snap.at, input: {} })}>
        {t.backup.start}
      </Button>
    </section>
  )
}

export const Extract = (): JSX.Element => {
  const { snap, run, busy } = useApp()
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

export const Copy = (): JSX.Element => {
  const { snap, run, busy, session } = useApp()
  const [phrase, setPhrase] = useState('')
  const second = snap.second
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.backup.copyTitle}</Heading>
      <p>{t.backup.copyIntro}</p>
      {session.chooseSecond ? (
        <Button disabled={busy} onClick={() => void session.chooseSecond?.()}>
          {t.backup.copyChoose}
        </Button>
      ) : null}
      {second ? <p class="ok">{t.backup.copyChosen(second)}</p> : null}
      <Button primary disabled={busy || !second} onClick={() => void run({ type: 'step', at: snap.at, input: {} })}>
        {t.backup.copyMake}
      </Button>
      <details>
        <summary>{t.backup.copyWithout}</summary>
        <p>{t.backup.copyWarn}</p>
        <Field label={t.backup.copyPhrase} value={phrase} onInput={setPhrase} />
        <Button disabled={busy || phrase !== 'ONE COPY'} onClick={() => void run({ type: 'step', at: snap.at, input: { phrase } })}>
          {t.backup.copyGo}
        </Button>
      </details>
    </section>
  )
}

export const Unconfirmed = (): JSX.Element | null => {
  const { snap, session, busy } = useApp()
  const [result, setResult] = useState<{ accepted: number; refused: string[] } | null>(null)
  if (!session.confirmFiles) return null
  if (snap.unconfirmed.length === 0) {
    if (!session.saveJournal || !(snap.canRollback || snap.mode === 'rollback')) return null
    return (
      <section class="panel" aria-labelledby="journal-title">
        <h3 id="journal-title">{t.backup.journalTitle}</h3>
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

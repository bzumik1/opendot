import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import type { Hosts, Session } from '../host/types'
import { Button, Command, FilePick, Heading } from './kit'
import { errorOf } from './format'
import type { Problem } from './hooks'
import { COMPANION_COMMAND, t } from './text'

const List = (props: { items: string[] }): JSX.Element => (
  <ul>
    {props.items.map((item) => (
      <li key={item}>{item}</li>
    ))}
  </ul>
)

export interface Opening {
  opening: boolean
  problem: Problem | null
  open(work: () => Promise<Session>): Promise<void>
}

export const useOpening = (onSession: (session: Session) => void): Opening => {
  const [opening, setOpening] = useState(false)
  const [problem, setProblem] = useState<Problem | null>(null)
  const open = async (work: () => Promise<Session>): Promise<void> => {
    setProblem(null)
    setOpening(true)
    try {
      onSession(await work())
    } catch (error) {
      setProblem(errorOf(error))
      setOpening(false)
    }
  }
  return { opening, problem, open }
}

export const Start = (props: { hosts: Hosts; code: string | null; opening: Opening }): JSX.Element => {
  const { hosts, code } = props
  const { opening, problem, open } = props.opening
  const caps = hosts.capabilities()
  const [earlier, setEarlier] = useState<File[]>([])
  const rows: [keyof typeof t.start.caps, boolean][] = [
    ['secure', caps.secure],
    ['usb', caps.usb],
    ['serial', caps.serial],
    ['bluetooth', caps.bluetooth],
    ['folder', caps.folder],
  ]
  const error = problem ? (
    <div class="error" role="alert">
      <p class="error-title">{code !== null ? t.start.companionFailed : t.start.openFailed}</p>
      <p>{problem.text}</p>
      <p class="help">
        {t.error.code}: <code>{problem.code}</code>
      </p>
      {code !== null ? <p>{t.start.companionFailedHelp}</p> : null}
    </div>
  ) : null
  if (code !== null) {
    return (
      <section class="panel" aria-labelledby="stage-title">
        <Heading>{t.start.title}</Heading>
        <Basics />
        <p role="status">{opening ? t.start.companionConnecting : ''}</p>
        {error}
        {problem ? <Button onClick={() => location.reload()}>{t.error.reload}</Button> : null}
      </section>
    )
  }
  if (hosts.served) {
    return (
      <section class="panel" aria-labelledby="stage-title">
        <Heading>{t.start.companionGone}</Heading>
        <p>{t.start.companionGoneHelp}</p>
      </section>
    )
  }
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.start.title}</Heading>
      <Basics />
      <h3>{t.start.capsTitle}</h3>
      <dl class="caps">
        {rows.map(([key, value]) => (
          <div key={key}>
            <dt>{t.start.caps[key]}</dt>
            <dd>{value ? t.start.capYes : t.start.capNo}</dd>
          </div>
        ))}
      </dl>
      {caps.mobile ? <p class="warning">{t.start.mobile}</p> : null}
      {!caps.secure ? <p class="warning">{t.start.unsecure}</p> : null}
      {caps.missing.length > 0 ? (
        <>
          <p>{t.start.missingTitle}:</p>
          <List items={caps.missing} />
        </>
      ) : null}
      {caps.direct ? (
        <div>
          <h3>{t.start.directTitle}</h3>
          <p>{t.start.directText}</p>
          <p>{caps.folder ? t.start.folderText : t.start.downloadsText}</p>
          {caps.folder ? (
            <Button primary disabled={opening} onClick={() => void open(() => hosts.openFolder())}>
              {t.start.chooseFolder}
            </Button>
          ) : null}
          <details open={!caps.folder}>
            <summary>{t.start.useDownloads}</summary>
            <p>{t.start.downloadsText}</p>
            <FilePick label={t.start.earlierFiles} multiple onFiles={setEarlier} state={earlier.length > 0 ? `${earlier.length}` : undefined} />
            <Button primary={!caps.folder} disabled={opening} onClick={() => void open(() => hosts.openDownloads(earlier))}>
              {t.start.useDownloads}
            </Button>
          </details>
          <h3>{t.start.companionTitle}</h3>
          <Command label={t.start.companionRun} text={COMPANION_COMMAND} />
          <p class="help">{t.start.companionRunAfter}</p>
        </div>
      ) : (
        <div>
          <h3>{t.start.companionTitle}</h3>
          <p>{t.start.companionText}</p>
          <Command label={t.start.companionRun} text={COMPANION_COMMAND} />
          <p class="help">{t.start.companionRunAfter}</p>
        </div>
      )}
      <p role="status">{opening ? t.start.sessionOpening : ''}</p>
      {error}
    </section>
  )
}

const Basics = (): JSX.Element => (
  <div>
    <p>{t.start.intro}</p>
    <h3>{t.start.hardwareTitle}</h3>
    <List items={t.start.hardware} />
    <h3>{t.start.powerTitle}</h3>
    <List items={t.start.power} />
    <p class="warning">{t.start.risk}</p>
  </div>
)

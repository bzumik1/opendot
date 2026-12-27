import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import type { KeyMode } from '../core/journal'
import { Button, Command, Field, FilePick, Heading } from './kit'
import { fileSource } from './format'
import { DemoFiles, DemoMac } from './demo'
import { useApp } from './hooks'
import { t } from './text'

const MODES: KeyMode[] = ['import', 'no-updates', 'generate']
const PUBLIC = ['approver.pub', 'controller.pub', 'install.pub', 'control.pub']

export const Keys = (): JSX.Element => {
  const { snap, run, put, busy, session } = useApp()
  const [mode, setMode] = useState<KeyMode>('import')
  const [phrase, setPhrase] = useState('')
  const [changing, setChanging] = useState(false)
  const [mac, setMac] = useState('')
  const [name, setName] = useState('')
  const [approver, setApprover] = useState('')
  const chosen = snap.keys
  const present = (file: string): string => `${file}: ${snap.keyFiles.includes(file) ? t.keys.present : t.keys.missing}`
  const single = (role: string) => (files: File[]) => void put(files.slice(0, 1).map((file) => ({ role, source: fileSource(file) })))
  const choose = chosen === null || changing
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.keys.title}</Heading>
      <p>{t.keys.intro}</p>
      {session.storage === 'downloads' ? <p class="warning">{t.keys.downloadsWarn}</p> : null}
      {choose ? (
        <>
          <fieldset>
            <legend>{t.keys.modeTitle}</legend>
            {MODES.map((entry) => (
              <label key={entry} class="radio">
                <input type="radio" name="key-mode" value={entry} checked={mode === entry} onChange={() => setMode(entry)} />
                <span>
                  <strong>{t.keys.modes[entry].name}</strong>
                  <span class="help block">{t.keys.modes[entry].text}</span>
                </span>
              </label>
            ))}
          </fieldset>
          {mode === 'generate' ? <Field label={t.keys.phraseLabel} value={phrase} onInput={setPhrase} /> : null}
          <Button
            primary
            disabled={busy}
            onClick={async () => {
              const result = await run({ type: 'keys', at: snap.at, mode, ...(mode === 'generate' ? { phrase } : {}) })
              if (result.ok) setChanging(false)
            }}
          >
            {t.keys.choose}
          </Button>
        </>
      ) : (
        <>
          <p>
            <strong>{t.keys.modes[chosen.mode].name}</strong>
          </p>
          {chosen.devicePub ? <Command label={t.keys.devicePub} text={chosen.devicePub} /> : null}
          {chosen.devicePub ? <p class="help">{t.keys.devicePubHelp}</p> : null}
          {chosen.mode !== 'no-updates' ? <DemoFiles /> : null}
          {chosen.mode === 'import' ? (
            <>
              <h3>{t.keys.importFiles}</h3>
              <ul class="plain">
                {PUBLIC.map((file) => (
                  <li key={file}>
                    <FilePick label={file} disabled={busy} onFiles={single(`public/${file}`)} state={present(file)} />
                  </li>
                ))}
              </ul>
            </>
          ) : null}
          {chosen.mode === 'generate' ? (
            <>
              <p>{session.storage === 'downloads' ? t.keys.generatedDownloads : t.keys.generatedHelp}</p>
              <ul class="plain">
                {PUBLIC.map((file) => (
                  <li key={file}>{present(file)}</li>
                ))}
              </ul>
              <FilePick label={t.keys.approvedChoose} disabled={busy} onFiles={single('approved')} />
            </>
          ) : null}
          {chosen.mode === 'no-updates' ? <Field label={t.keys.approverLabel} value={approver} onInput={setApprover} mono /> : null}
          <FilePick label={t.keys.caChoose} disabled={busy} onFiles={single('stage/ha-ca.pem')} state={present('ha-ca.pem')} />
          <DemoMac onFill={setMac} />
          <Field label={t.keys.mac} help={t.keys.macHelp} value={mac} onInput={setMac} />
          <Field label={t.keys.name} help={t.keys.nameHelp} value={name} onInput={setName} />
          <Button
            primary
            disabled={busy || !mac.trim()}
            onClick={() => void run({ type: 'step', at: snap.at, input: { mac, name, ...(chosen.mode === 'no-updates' ? { approver } : {}) } })}
          >
            {t.keys.save}
          </Button>
          <Button disabled={busy} onClick={() => setChanging(true)}>
            {t.keys.change}
          </Button>
        </>
      )}
      {snap.canGoBack ? (
        <details>
          <summary>{t.keys.backToRelease}</summary>
          <p>{t.keys.backHelp}</p>
          <Button disabled={busy} onClick={() => void run({ type: 'back', at: snap.at })}>
            {t.keys.backToRelease}
          </Button>
        </details>
      ) : null}
    </section>
  )
}

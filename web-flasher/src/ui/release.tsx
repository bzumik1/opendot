import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import { PACKAGE_FILES } from '../core/package'
import { Button, Field, FilePick, Heading } from './kit'
import { fileSource, relative, releaseRole } from './format'
import { useApp } from './hooks'
import { t } from './text'

export const Release = (): JSX.Element => {
  const { snap, run, put, busy } = useApp()
  const [a, setA] = useState('')
  const [b, setB] = useState('')
  const [sha, setSha] = useState('')
  const [note, setNote] = useState('')
  const folder = async (files: File[]): Promise<void> => {
    const listed = files.map((file) => ({ file, role: releaseRole(relative(file), PACKAGE_FILES) }))
    const use = listed.filter((entry): entry is { file: File; role: string } => entry.role !== null)
    if (await put(use.map((entry) => ({ role: entry.role, source: fileSource(entry.file) })))) {
      setNote(t.release.folderResult(use.length, listed.length - use.length))
    }
  }
  const single = (role: string) => (files: File[]) => void put(files.slice(0, 1).map((file) => ({ role, source: fileSource(file) })))
  const options = (value: string, onChange: (value: string) => void, label: string): JSX.Element => (
    <div class="field">
      <label for={`select-${label}`}>{label}</label>
      <select id={`select-${label}`} value={value} onChange={(event) => onChange((event.currentTarget as HTMLSelectElement).value)}>
        <option value="">{t.release.versionNone}</option>
        {snap.versions.map((version) => (
          <option key={version} value={version}>
            {version}
          </option>
        ))}
      </select>
    </div>
  )
  const state = (on: boolean): string => (on ? t.release.yes : t.release.no)
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.release.title}</Heading>
      <p>{t.release.intro}</p>
      <FilePick label={t.release.folderChoose} directory disabled={busy} onFiles={(files) => void folder(files)} state={note || t.release.folderHelp} />
      <FilePick label={t.release.ubootChoose} disabled={busy} onFiles={single('uboot')} />
      <FilePick label={t.release.approvedChoose} disabled={busy} onFiles={single('approved')} />
      <h3>{t.release.present}</h3>
      <ul class="plain">
        <li>
          {t.release.haveBuilds(snap.versions.length)}
        </li>
        <li>
          {t.release.haveApproved}: {state(snap.approved)}
        </li>
        <li>
          {t.release.haveUboot}: {state(snap.uboot)}
        </li>
      </ul>
      {options(a, setA, t.release.versionA)}
      {options(b, setB, t.release.versionB)}
      <Field label={t.release.ubootSha} help={t.release.ubootShaHelp} value={sha} onInput={setSha} mono />
      <Button
        primary
        disabled={busy || !a || !b || !sha.trim()}
        onClick={() => void run({ type: 'step', at: snap.at, input: { versionA: a, versionB: b, ubootSha: sha } })}
      >
        {t.release.check}
      </Button>
    </section>
  )
}

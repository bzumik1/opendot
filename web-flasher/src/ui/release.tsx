import type { JSX } from 'preact'
import { useEffect, useRef, useState } from 'preact/hooks'
import { Stop } from '../core/stop'
import type { Source } from '../core/store'
import { comparison, digestOf, droppedFiles, entriesOf, readBundle, type Bundle, type Entry, type SetCheck } from './bundle'
import { DemoFiles, DemoPublished } from './demo'
import { Button, Field, FilePick, Heading } from './kit'
import { errorOf, fileSource, relative } from './format'
import { useApp } from './hooks'
import { t } from './text'

const SUM = /^[0-9a-f]{64}$/

const Match = (props: { value: string; digest: string | undefined }): JSX.Element | null => {
  const value = props.value.trim().toLowerCase()
  if (value === '') return null
  if (!SUM.test(value)) return <p class="help">{t.release.short(value.length)}</p>
  if (props.digest === undefined) return <p class="help">{t.release.unknown}</p>
  return value === props.digest ? <p class="ok">{t.release.match}</p> : <p class="bad">{t.release.differs}</p>
}

const SignedSet = (props: { bundle: Bundle; onSums: (sums: Record<string, string>) => void }): JSX.Element => {
  const [paper, setPaper] = useState('')
  const [result, setResult] = useState<SetCheck | null>(null)
  const [working, setWorking] = useState(false)
  const [comparing] = useState(comparison)
  useEffect(() => comparing.drop, [comparing])
  const compare = (): void => {
    setWorking(true)
    void comparing.run(props.bundle, paper, (found) => {
      setWorking(false)
      setResult(found)
      props.onSums(found.ok ? found.sums : {})
    })
  }
  return (
    <div class="card">
      <h3>{t.release.setTitle}</h3>
      <p>{t.release.setText}</p>
      <Field
        label={t.release.setPaper}
        value={paper}
        onInput={(value) => {
          comparing.drop()
          setWorking(false)
          setPaper(value)
          setResult(null)
          props.onSums({})
        }}
        mono
      />
      <Button disabled={working || !SUM.test(paper.trim().toLowerCase())} onClick={compare}>
        {t.release.setCheck}
      </Button>
      <div role="status">{result ? <p class={result.ok ? 'ok' : 'bad'}>{result.text}</p> : null}</div>
    </div>
  )
}

const Drop = (props: { disabled: boolean; note: string; onEntries: (entries: Entry[]) => Promise<void>; onFail: (error: unknown) => void }): JSX.Element => {
  const [over, setOver] = useState(false)
  const take = async (transfer: DataTransfer): Promise<void> => {
    try {
      const files = await droppedFiles(entriesOf(transfer))
      await props.onEntries(files.map(({ path, file }) => ({ path, source: fileSource(file) })))
    } catch (error) {
      props.onFail(error)
    }
  }
  return (
    <div
      class={over ? 'drop over' : 'drop'}
      onDragOver={(event) => {
        event.preventDefault()
        if (!props.disabled) setOver(true)
      }}
      onDragLeave={() => setOver(false)}
      onDrop={(event) => {
        event.preventDefault()
        setOver(false)
        if (!props.disabled && event.dataTransfer) void take(event.dataTransfer)
      }}
    >
      <p class="drop-title">{over ? t.release.dropping : t.release.drop}</p>
      <FilePick
        label={t.release.folderChoose}
        directory
        disabled={props.disabled}
        onFiles={(files) => void props.onEntries(files.map((file) => ({ path: relative(file), source: fileSource(file) })))}
        state={props.note || t.release.folderHelp}
      />
    </div>
  )
}

export const Release = (): JSX.Element => {
  const { snap, run, put, busy, fail } = useApp()
  const [a, setA] = useState('')
  const [b, setB] = useState('')
  const [pair, setPair] = useState(snap.pair || (snap.uboots.includes('uboot_a') && snap.uboots.includes('uboot_b')))
  const [sums, setSums] = useState({ ubootSha: '', ubootShaA: '', ubootShaB: '' })
  const [digests, setDigests] = useState<Record<string, string | undefined>>({})
  const [bundle, setBundle] = useState<Bundle | null>(null)
  const [note, setNote] = useState('')
  const [reading, setReading] = useState(false)
  const [source, setSource] = useState(false)
  const [round, setRound] = useState(0)
  const newest = useRef<Record<string, Source>>({})
  const locked = busy || reading
  useEffect(() => {
    if (a || b || snap.versions.length !== 2) return
    setA(snap.versions[0] as string)
    setB(snap.versions[1] as string)
  }, [snap.versions])

  const forget = (): void => {
    setBundle(null)
    setRound((old) => old + 1)
    setDigests({})
    setSums({ ubootSha: '', ubootShaA: '', ubootShaB: '' })
    setSource(false)
  }
  const send = async (files: { role: string; source: Source }[]): Promise<boolean> => {
    if (files.length === 0 || !(await put(files))) return false
    const own = files.filter(({ role }) => role.startsWith('uboot'))
    for (const { role, source: file } of own) newest.current[role] = file
    const found = await Promise.all(own.map(async ({ role, source: file }) => [role, file, await digestOf(file)] as const))
    setDigests((old) => ({ ...old, ...Object.fromEntries(found.filter(([role, file]) => newest.current[role] === file).map(([role, , digest]) => [role, digest])) }))
    return true
  }
  const folder = async (entries: Entry[]): Promise<void> => {
    fail(null)
    setNote('')
    forget()
    setReading(true)
    try {
      const found = await readBundle(entries)
      setBundle(found)
      if (await send(found.found.filter(({ role }) => role !== 'flasher' || !snap.flasher))) {
        if (found.pair !== null) setPair(found.pair)
        setNote(t.release.folderResult(found.found.length, found.skipped))
      } else if (found.found.length === 0) setNote(t.release.folderResult(0, found.skipped))
    } catch (error) {
      fail(errorOf(error))
    } finally {
      setReading(false)
    }
  }
  const sample = (): void => {
    setBundle(null)
    setSource(false)
    setPair(true)
    setDigests(snap.demo ? { uboot_a: snap.demo.published.a, uboot_b: snap.demo.published.b } : {})
  }
  const single = (role: string) => (files: File[]) => {
    const kept = digests
    forget()
    setDigests({ ...kept, [role]: undefined })
    void send(files.slice(0, 1).map((file) => ({ role, source: fileSource(file) })))
  }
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
  const uboots = pair
    ? [
        { role: 'uboot_a', key: 'ubootShaA' as const, text: t.release.uboots.a },
        { role: 'uboot_b', key: 'ubootShaB' as const, text: t.release.uboots.b },
      ]
    : [{ role: 'uboot', key: 'ubootSha' as const, text: t.release.uboots.both }]
  const wanted = Object.fromEntries(uboots.map(({ key }) => [key, sums[key].trim().toLowerCase()]))
  const whole = snap.versions.length > 1 && snap.approved && uboots.every(({ role }) => snap.uboots.includes(role))
  const item = (name: string, on: boolean): JSX.Element => (
    <li key={name} data-have={on ? 'yes' : 'no'}>
      {name}: {on ? t.release.yes : t.release.no}
    </li>
  )
  return (
    <section class="panel" aria-labelledby="stage-title">
      <Heading>{t.release.title}</Heading>
      <p>{t.release.intro}</p>
      <DemoFiles onDone={sample} />
      <Drop
        disabled={locked}
        note={reading ? t.release.reading : note}
        onEntries={folder}
        onFail={(error) => fail(error instanceof Stop ? errorOf(error) : { code: 'E_PACKAGE', text: t.release.unreadable })}
      />
      {bundle && bundle.problems.length > 0 ? (
        <div class="warning">
          <p>
            <strong>{t.release.problems}</strong>
          </p>
          <ul>
            {bundle.problems.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        </div>
      ) : null}
      <h3>{t.release.foundTitle}</h3>
      <ul class="have">
        <li data-have={snap.versions.length > 1 ? 'yes' : 'no'}>{t.release.haveBuilds(snap.versions.length)}</li>
        {item(t.release.haveApproved, snap.approved)}
        {uboots.map(({ role, text }) => item(text.have, snap.uboots.includes(role)))}
      </ul>
      <fieldset>
        <legend>{t.release.ubootKind}</legend>
        {[false, true].map((value) => (
          <label class="radio" key={String(value)}>
            <input type="radio" name="uboot-kind" checked={pair === value} disabled={locked} onChange={() => {
                setPair(value)
                setSource(false)
              }}
            />
            <span>
              <strong>{value ? t.release.ubootPair : t.release.ubootSingle}</strong>
              <span class="help block">{value ? t.release.ubootPairHelp : t.release.ubootSingleHelp}</span>
            </span>
          </label>
        ))}
      </fieldset>
      <details class="singles" open={!whole}>
        <summary>{t.release.singles}</summary>
        {uboots.map(({ role, text }) => (
          <FilePick key={role} label={text.choose} disabled={locked} onFiles={single(role)} />
        ))}
        <FilePick label={t.release.approvedChoose} disabled={locked} onFiles={single('approved')} />
      </details>
      <h3>{t.release.versionsTitle}</h3>
      <div class="pair">
        {options(a, setA, t.release.versionA)}
        {options(b, setB, t.release.versionB)}
      </div>
      <h3>{t.release.sumsTitle}</h3>
      <p>{t.release.sumsText}</p>
      <DemoPublished onFill={(first, second) => setSums({ ...sums, ubootShaA: first, ubootShaB: second })} />
      {bundle?.set ? (
        <SignedSet
          key={round}
          bundle={bundle}
          onSums={(found) => {
            setSums({ ubootSha: found.uboot ?? '', ubootShaA: found.uboot_a ?? '', ubootShaB: found.uboot_b ?? '' })
            setSource(false)
          }}
        />
      ) : null}
      {uboots.map(({ role, key, text }) => (
        <div key={role}>
          <Field label={text.sha} help={t.release.ubootShaHelp} value={sums[key]} onInput={(value) => setSums({ ...sums, [key]: value })} mono />
          <Match value={sums[key]} digest={digests[role]} />
        </div>
      ))}
      <label class="check">
        <input type="checkbox" checked={source} onChange={(event) => setSource((event.currentTarget as HTMLInputElement).checked)} />
        <span>{t.release.source}</span>
      </label>
      <Button
        primary
        disabled={locked || !source || !a || !b || uboots.some(({ key }) => !sums[key].trim())}
        onClick={() => void run({ type: 'step', at: snap.at, input: { versionA: a, versionB: b, ...wanted } })}
      >
        {t.release.check}
      </Button>
    </section>
  )
}

import type { JSX } from 'preact'
import { useCallback, useEffect, useRef, useState } from 'preact/hooks'
import type { Action, Snapshot } from '../core/backend'
import { stepAt, type Step } from '../core/plan'
import type { Hosts, Session } from '../host/types'
import { Backup, Copy, CopyB, Extract, SecondLost, Unconfirmed } from './backup'
import { CheckpointPanel, Preflight } from './checkpoint'
import { Connect } from './connect'
import { DemoBar } from './demo'
import { Finish } from './finish'
import { errorOf } from './format'
import { AppContext, useApp, type App, type Problem } from './hooks'
import { DeviceStep, Dryrun, StepList, Verified } from './install'
import { Button, Heading } from './kit'
import { Keys } from './keys'
import { LogPanel } from './log'
import { Recover } from './recover'
import { Release } from './release'
import { Rollback, RollbackStart } from './rollback'
import { Start } from './start'
import { Danger, ErrorBox, Lost, Working } from './status'
import { stages, t } from './text'

type Mark = 'done' | 'current' | 'later' | 'unavailable'

const stageOf = (snap: Snapshot, back: boolean): { stage: number; key: string } => {
  const step = stepAt(snap.position, snap.pair)
  if (snap.mode === 'rollback') return { stage: 7, key: `rollback/${snap.rollback}` }
  if (back) return { stage: 7, key: 'rollback/start' }
  if (step.kind === 'backup' && snap.link !== 'serial') return { stage: 2, key: 'connect' }
  return { stage: step.stage, key: step.id }
}

const Nav = (props: { stage: number; furthest: number; canBack: boolean; onBack: () => void }): JSX.Element => (
  <nav aria-label={t.app.stagesLabel}>
    <ol class="stages">
      {stages.map((name, index) => {
        const number = index + 1
        let mark: Mark = number < props.furthest ? 'done' : number === props.stage ? 'current' : 'later'
        if (number === 7) mark = props.stage === 7 ? 'current' : props.canBack ? 'later' : 'unavailable'
        if (number === props.furthest && props.stage === 7) mark = 'later'
        const label: Record<Mark, string> = { done: t.app.done, current: t.app.current, later: t.app.later, unavailable: t.app.unavailable }
        return (
          <li key={name} data-mark={mark} aria-current={mark === 'current' ? 'step' : undefined}>
            {number === 7 && props.canBack && props.stage !== 7 ? (
              <button type="button" class="link" onClick={props.onBack} aria-label={`${number}. ${name}. ${t.app.backAvailable}`}>
                <span class="num">{number}</span> {name}
              </button>
            ) : (
              <span>
                <span class="num">{number}</span> {name}
              </span>
            )}
            <span class="offscreen"> ({label[mark]})</span>
          </li>
        )
      })}
    </ol>
  </nav>
)

interface Frame {
  stage: number
  furthest: number
  canBack: boolean
  onBack: () => void
  onHelp: () => void
  snap?: Snapshot
  children: JSX.Element | JSX.Element[]
}

const Logo = (): JSX.Element => (
  <svg class="mark" viewBox="0 0 32 32" aria-hidden="true">
    <circle cx="16" cy="16" r="13" />
    <path d="M7 21a10 10 0 0 0 18 0" />
  </svg>
)

const Shell = (props: Frame): JSX.Element => (
  <>
    <a class="skip" href="#main">
      {t.app.skip}
    </a>
    <header>
      <Logo />
      <div class="name">
        <h1>{t.app.title}</h1>
        <p>{t.app.subtitle}</p>
      </div>
      {props.snap ? (
        <p class="link-state" data-link={props.snap.link}>
          <span class="dot" aria-hidden="true" />
          {t.app.link[props.snap.link]}
        </p>
      ) : null}
      <Button onClick={props.onHelp}>{t.app.recovery}</Button>
    </header>
    <div class="layout">
      <Nav stage={props.stage} furthest={props.furthest} canBack={props.canBack} onBack={props.onBack} />
      <main id="main">{props.children}</main>
    </div>
    <footer>
      <p>{t.app.footer}</p>
    </footer>
  </>
)

const Barred = (props: { go: () => void }): JSX.Element => (
  <section class="panel" aria-labelledby="stage-title">
    <Heading>{t.barred.title}</Heading>
    <p>{t.barred.text}</p>
    <p>{t.barred.next}</p>
    <Button primary onClick={props.go}>
      {t.barred.go}
    </Button>
  </section>
)

const Body = (props: { step: Step; stage: number; back: boolean; setBack: (value: boolean) => void }): JSX.Element => {
  const { snap, run } = useApp()
  const { step } = props
  if (snap.mode === 'rollback') return <Rollback />
  if (props.back) return <RollbackStart leave={() => props.setBack(false)} />
  if (snap.first === 'b' && !snap.canRollback) return <CopyB />
  if (snap.barred) return <Barred go={() => props.setBack(true)} />
  if (props.stage === 2) {
    return (
      <section class="panel" aria-labelledby="stage-title">
        <Heading>{t.connect.title}</Heading>
        <Connect need="serial" />
      </section>
    )
  }
  switch (step.kind) {
    case 'confirm':
      return <Preflight step={step} />
    case 'report': {
      const expect = step.expect
      return (
        <CheckpointPanel
          key={step.id}
          title={step.title}
          cold={step.cold === true}
          slot={expect?.slot ?? 'a'}
          trial={expect?.trial ?? 0}
          command={step.command}
          afterTrial={step.afterTrial}
          submit={async (input) => void (await run({ type: 'step', at: snap.at, input }))}
        />
      )
    }
    case 'backup':
      return <Backup />
    case 'extract':
      return <Extract />
    case 'copy':
      return <Copy />
    case 'package':
      return <Release />
    case 'keys':
      return <Keys />
    case 'dryrun':
      return <Dryrun step={step} />
    case 'finish':
      return <Finish />
    default:
      return <DeviceStep step={step} />
  }
}

const Running = (props: { session: Session; hosts: Hosts }): JSX.Element => {
  const { session, hosts } = props
  const client = session.client
  const [snap, setSnap] = useState<Snapshot>(client.snapshot())
  const [pending, setPending] = useState(false)
  const [local, setLocal] = useState<Problem | null>(null)
  const [lost, setLost] = useState<string | null>(null)
  const [back, setBack] = useState(false)
  const [help, setHelp] = useState(false)
  const main = useRef<HTMLElement | null>(null)

  useEffect(() => {
    setSnap(client.snapshot())
    session.lost?.((text) => setLost(text))
    return client.subscribe(() => setSnap(client.snapshot()))
  }, [session])

  const run = useCallback(
    async (action: Action) => {
      setPending(true)
      setLocal(null)
      try {
        return { ok: true, value: await client.act(action) }
      } catch (error) {
        const problem = errorOf(error)
        if (client.snapshot().error?.code !== problem.code) setLocal(problem)
        return { ok: false, value: null }
      } finally {
        setPending(false)
      }
    },
    [client],
  )

  const put = useCallback(
    async (files: { role: string; source: Parameters<typeof client.putFile>[1] }[]) => {
      setPending(true)
      setLocal(null)
      try {
        for (const file of files) await client.putFile(file.role, file.source)
        return true
      } catch (error) {
        const problem = errorOf(error)
        if (client.snapshot().error?.code !== problem.code) setLocal(problem)
        return false
      } finally {
        setPending(false)
      }
    },
    [client],
  )

  const app: App = { snap, session, hosts, pending, busy: pending || snap.busy !== null, run, put, fail: setLocal }
  const step = stepAt(snap.position, snap.pair)
  const where = stageOf(snap, back && snap.canRollback)
  const forward = snap.mode === 'forward' ? (step.kind === 'backup' && snap.link !== 'serial' ? 2 : step.stage) : step.stage
  useEffect(() => {
    if (!snap.canRollback) setBack(false)
  }, [snap.canRollback])
  useEffect(() => {
    const heading = main.current?.querySelector<HTMLElement>('#stage-title')
    heading?.focus()
  }, [where.key, help])
  useEffect(() => {
    if (!snap.busy?.danger) return undefined
    const guard = (event: BeforeUnloadEvent): void => event.preventDefault()
    window.addEventListener('beforeunload', guard)
    return () => window.removeEventListener('beforeunload', guard)
  }, [snap.busy?.danger])

  const problem = local ?? snap.error
  const goBack = (): void => {
    setHelp(false)
    setBack(true)
  }
  const stamped = problem?.code === 'E_STAMPED' && snap.stamped !== null
  return (
    <AppContext.Provider value={app}>
      <Shell stage={where.stage} furthest={forward} canBack={snap.canRollback} onBack={goBack} onHelp={() => setHelp(true)} snap={snap}>
        <div ref={(node) => void (main.current = node)} class="content" aria-busy={app.busy ? 'true' : 'false'}>
          <DemoBar key={snap.demo?.scenario ?? ''} />
          <Danger />
          {lost !== null ? <Lost text={lost} /> : null}
          <ErrorBox problem={stamped ? null : problem} position={snap.position} pair={snap.pair} rollback={snap.mode === 'rollback'} started={snap.started} />
          <Working />
          {help ? (
            <Recover snap={snap} lost={lost !== null} leave={() => setHelp(false)} goBack={snap.canRollback && !app.busy ? goBack : null} />
          ) : (
            <>
              <Body step={step} stage={where.stage} back={back && snap.canRollback} setBack={setBack} />
              <SecondLost step={step} />
              <Unconfirmed />
              {step.stage === 6 && snap.mode === 'forward' ? <StepList /> : null}
              {snap.mode === 'forward' && step.stage !== 6 ? <Verified lines={snap.verified.slice(-3)} title={t.install.verifiedTitle} /> : null}
            </>
          )}
          <LogPanel />
        </div>
      </Shell>
    </AppContext.Provider>
  )
}

export const Root = (props: { hosts: Hosts }): JSX.Element => {
  const [session, setSession] = useState<Session | null>(null)
  const [help, setHelp] = useState(false)
  if (session) return <Running session={session} hosts={props.hosts} />
  return (
    <Shell stage={1} furthest={1} canBack={false} onBack={() => {}} onHelp={() => setHelp(true)}>
      <div class="content">
        {help ? <Recover snap={null} lost={false} leave={() => setHelp(false)} goBack={null} /> : null}
        <div hidden={help}>
          <Start hosts={props.hosts} onSession={setSession} />
        </div>
      </div>
    </Shell>
  )
}

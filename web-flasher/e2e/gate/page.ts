import type { Accepted, Chosen, Phase, Recognised } from '../../src/core/gate'
import { SYSTEM } from '../../src/core/package'
import { chosenFile } from '../../src/host/chosen'
import type { LockEnvironment } from '../../src/host/guard'
import { openSession, type Session } from '../../src/host/session'
import { openVault, type PrivateVault } from '../../src/host/vault'
import { signedRelease, unitFiles } from '../../testkit/archive'
import { knownEcho, knownSoft } from '../../testkit/known-echo'
import { OTHER_BOOT, releaseFiles } from '../../testkit/vault'

export type Outcome = { ok: true } | { ok: false; code: string; message: string }

export type Point = 'reading' | 'sealing' | 'checking'

export interface Lab {
  held: boolean
  hold(point: Point, at?: number): void
  release(): void
  gets(): number
  pieces(): number
  open(): Promise<Outcome>
  prepare(): Promise<Outcome>
  save(): Promise<Outcome>
  choose(): Promise<Outcome>
  attach(): Promise<Outcome>
  write(): Promise<Outcome>
  read(): Promise<Outcome>
  phase(): Phase
  flashed(): string[]
}

const echo = knownEcho()
const signature = signedRelease()
const { soft, state, restart, upload } = knownSoft(echo)
let session: Session
let recognised: Recognised
let accepted: Accepted
let picked: Chosen

let armed: { point: Point; at: number } | null = null
let release = (): void => {}

const due = (point: Point): boolean => armed?.point === point && --armed.at === 0

const pause = (): Promise<void> => {
  armed = null
  lab.held = true
  return new Promise<void>((resolve) => {
    release = resolve
  })
}

soft.before = (command) => (command.name === 'nand' && due('reading') ? pause() : undefined)

const holding = (): PrivateVault => {
  const real = openVault()
  return new Proxy(real, {
    get: (target, key) => (...args: unknown[]) => {
      const call = (...given: unknown[]) => (target as unknown as Record<string | symbol, (...all: unknown[]) => unknown>)[key]!(...given)
      if (key === 'resize' && args[0] === 'backup' && due('sealing')) return pause().then(() => call(...args))
      if (key !== 'check' || !due('checking')) return call(...args)
      let paused: Promise<void> | null = null
      const verdict = call(args[0], () => (paused ??= pause())) as Promise<unknown>
      return verdict.then(async (value) => {
        await paused
        return value
      })
    },
  }) as PrivateVault
}

const element = <T extends Element>(id: string): T => document.querySelector(id) as T

const download = (file: Blob, name: string): void => {
  const link = element<HTMLAnchorElement>('#save')
  link.href = URL.createObjectURL(file)
  link.download = name
  link.click()
}

element<HTMLInputElement>('#chosen').addEventListener('change', (event) => {
  picked = chosenFile(event)
})

const tried = async (work: () => Promise<unknown>): Promise<Outcome> => {
  try {
    await work()
    return { ok: true }
  } catch (error) {
    const { code, message } = error as { code?: string; message: string }
    return { ok: false, code: code ?? 'none', message }
  }
}

const read = () => session.read({ signed: signature.signed, open: releaseFiles(signature), draw: async () => unitFiles() })

const lab: Lab = {
  held: false,
  hold: (point, at = 1) => {
    lab.held = false
    armed = { point, at }
  },
  release: () => release(),
  gets: () => soft.asked.filter(({ name, words }) => name === 'get' && words[2] === '0').length,
  pieces: () => echo.wire.manifest.parts.length,
  open: () => tried(async () => {
    session = await openSession(window as unknown as LockEnvironment, { rules: echo.rules, download, vault: holding })
    await session.connect(soft.od)
  }),
  read: () => tried(read),
  prepare: () => tried(async () => {
    recognised = await session.recognise(await session.check(await read()))
    await session.save(recognised)
  }),
  save: () => tried(() => session.save(recognised)),
  choose: () => tried(async () => {
    accepted = await session.accept(recognised, picked)
  }),
  attach: () => tried(() => session.echo.attach(accepted)),
  write: () => tried(async () => {
    const { sha256, bytes } = signature.release.files.find(({ role }) => role === SYSTEM) as { sha256: string; bytes: number }
    state.images.set(sha256, { bytes, full: sha256 })
    await session.acceptWayBack(accepted, upload)
    restart(OTHER_BOOT)
    await session.connect(soft.od, true)
    await session.echo.attach(accepted)
    const permit = await session.permit(accepted)
    await session.echo.untouched(permit)
    await session.echo.access(permit)
    await session.echo.provision(permit, 'saved.tar')
    await session.echo.write(permit, 'system_b', 'image')
  }),
  phase: () => session.phase(),
  flashed: () => soft.asked.filter(({ name }) => name === 'flash').map(({ words }) => words.slice(1).join(' ')),
}

Object.assign(window, { lab })

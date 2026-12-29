import type { Accepted, Chosen, Phase, Recognised } from '../../src/core/gate'
import { chosenFile } from '../../src/host/chosen'
import type { LockEnvironment } from '../../src/host/guard'
import { openSession, type Session } from '../../src/host/session'
import { signedRelease, unitFiles } from '../../testkit/archive'
import { knownEcho, knownSoft } from '../../testkit/known-echo'
import { OTHER_BOOT, releaseFiles } from '../../testkit/vault'

export type Outcome = { ok: true } | { ok: false; code: string; message: string }

export interface Lab {
  open(): Promise<Outcome>
  prepare(): Promise<Outcome>
  choose(): Promise<Outcome>
  attach(): Promise<Outcome>
  write(): Promise<Outcome>
  read(): Promise<Outcome>
  phase(): Phase
  flashed(): string[]
}

const echo = knownEcho()
const signature = signedRelease()
const { soft, restart, upload } = knownSoft(echo)
let session: Session
let recognised: Recognised
let accepted: Accepted
let picked: Chosen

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
  open: () => tried(async () => {
    session = await openSession(window as unknown as LockEnvironment, { rules: echo.rules, download })
    await session.connect(soft.od)
  }),
  read: () => tried(read),
  prepare: () => tried(async () => {
    recognised = await session.recognise(await session.check(await read()))
    await session.save(recognised)
  }),
  choose: () => tried(async () => {
    accepted = await session.accept(recognised, picked)
  }),
  attach: () => tried(() => session.echo.attach(accepted)),
  write: () => tried(async () => {
    await session.acceptWayBack(accepted, upload)
    restart(OTHER_BOOT)
    await session.connect(soft.od)
    await session.echo.attach(accepted)
    const permit = await session.permit(accepted, false)
    await session.echo.write(permit, 'system_b', 'image', 'a'.repeat(64))
  }),
  phase: () => session.phase(),
  flashed: () => soft.asked.filter(({ name }) => name === 'flash').map(({ words }) => words.slice(1).join(' ')),
}

Object.assign(window, { lab })

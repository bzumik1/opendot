import type { Accepted, Phase, Recognised } from '../../src/core/gate'
import type { LockEnvironment } from '../../src/host/guard'
import { openSession, type Session } from '../../src/host/session'
import { signedRelease, unitFiles } from '../../testkit/archive'
import { knownEcho, knownSoft } from '../../testkit/known-echo'
import { BOOT, OTHER_BOOT, releaseFiles } from '../../testkit/vault'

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

const ORDER = 'opendot-flash: factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, uboot_b, uboot_a, userdata'

const echo = knownEcho()
const signature = signedRelease()
const { soft, state } = knownSoft(echo)
let session: Session
let recognised: Recognised
let accepted: Accepted

const element = <T extends Element>(id: string): T => document.querySelector(id) as T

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
    session = await openSession(window as unknown as LockEnvironment, { rules: echo.rules })
    await session.connect(soft.od)
  }),
  read: () => tried(read),
  prepare: () => tried(async () => {
    recognised = await session.recognise(await session.check(await read()))
    const link = element<HTMLAnchorElement>('#save')
    link.href = URL.createObjectURL(await session.saved(recognised))
    link.download = 'backup.tar'
    link.click()
  }),
  choose: () => tried(async () => {
    accepted = await session.accept(recognised, element<HTMLInputElement>('#chosen').files?.[0] as File)
  }),
  attach: () => tried(() => session.echo.attach(accepted)),
  write: () => tried(async () => {
    state.boot = OTHER_BOOT
    await session.connect(soft.od)
    const permit = await session.permit(accepted, async () => ({
      attach: { unit: echo.fingerprint, boot: BOOT },
      volumes: echo.volumes,
      acceptance: { code: 0, lines: [ORDER] },
      restart: { boot: OTHER_BOOT, fromFlash: false },
    }))
    await session.echo.write(permit, 'system_b', 'image', 'a'.repeat(64))
  }),
  phase: () => session.phase(),
  flashed: () => soft.asked.filter(({ name }) => name === 'flash').map(({ words }) => words.slice(1).join(' ')),
}

Object.assign(window, { lab })

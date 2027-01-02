import type { Accepted, Chosen, Copied, Recognised, Taken } from '../../../src/core/gate'
import { chosenFile } from '../../../src/host/chosen'
import type { LockEnvironment } from '../../../src/host/guard'
import { openSession, type Session } from '../../../src/host/session'
import { openVault } from '../../../src/host/vault'
import { signedRelease, unitFiles, wideRules } from '../../../testkit/archive'
import { realEcho } from '../../../testkit/real-echo'
import { releaseFiles, softEcho } from '../../../testkit/vault'

export interface Lab {
  open(): Promise<void>
  read(): Promise<{ capture: number; seal: number }>
  check(): Promise<void>
  recognise(): Promise<void>
  save(): Promise<void>
  choose(): Promise<void>
  hash(): Promise<{ size: number; checked: string; digest: string }>
  flashed(): number
  gets(): number
}

const echo = realEcho()
const signature = signedRelease('0.0-test', 100, undefined, wideRules)
const soft = softEcho(echo.backup)
let session: Session
let taken: Taken
let copied: Copied
let recognised: Recognised
let accepted: Accepted
let picked: Chosen

const element = <T extends Element>(id: string): T => document.querySelector(id) as T

element<HTMLInputElement>('#chosen').addEventListener('change', (event) => {
  picked = chosenFile(event)
})

const download = (file: Blob, name: string): void => {
  const link = element<HTMLAnchorElement>('#save')
  link.href = URL.createObjectURL(file)
  link.download = name
  link.click()
}

const lab: Lab = {
  open: async () => {
    session = await openSession(window as unknown as LockEnvironment, { rules: echo.rules, download })
    await session.connect(soft.od)
  },
  read: async () => {
    const started = performance.now()
    let captured = started
    taken = await session.read({
      signed: signature.signed,
      open: releaseFiles(signature),
      draw: async () => {
        captured = performance.now()
        return unitFiles()
      },
    })
    return { capture: captured - started, seal: performance.now() - captured }
  },
  check: async () => {
    copied = await session.check(taken)
  },
  recognise: async () => {
    recognised = await session.recognise(copied)
  },
  save: () => session.save(recognised),
  choose: async () => {
    accepted = await session.accept(recognised, picked)
    if (!accepted) throw new Error('nothing was accepted')
  },
  hash: async () => {
    const vault = openVault()
    const verdict = await vault.check(null)
    const digest = await vault.digest(await vault.file())
    vault.drop()
    return { size: verdict.size, checked: verdict.sha256, digest: digest.sha256 }
  },
  flashed: () => soft.asked.filter(({ name }) => name === 'flash').length,
  gets: () => soft.asked.filter(({ name, words }) => name === 'get' && words[2] === '0').length,
}

Object.assign(window, { lab })

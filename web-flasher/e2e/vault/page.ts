import { capture } from '../../src/core/capture'
import { openVault, type PrivateVault } from '../../src/host/vault'
import { rules, signedRelease, unitFiles } from '../../testkit/archive'
import { BOOT, releaseFiles, smallBackup, softEcho } from '../../testkit/vault'

export type Outcome =
  | { ok: true; size: number; sha256: string; checked: string; gets: number; former: boolean }
  | { ok: false; code: string; message: string }

export interface Lab {
  held: boolean
  violations: string[]
  run(holdAt?: number, seed?: number): Promise<Outcome>
  release(): void
  save(): Promise<void>
  remove(): Promise<void>
}

const signature = signedRelease()
let vault: PrivateVault | null = null
let release = (): void => {}

const lab: Lab = {
  held: false,
  violations: [],
  release: () => release(),
  run: async (holdAt, seed) => {
    vault?.drop()
    const real = openVault()
    const mine = new Proxy(real, {
      get: (target, key) => (...args: unknown[]) => {
        const call = (target as unknown as Record<string, (...given: unknown[]) => Promise<unknown>>)[key as string]!(...args)
        if (!call?.then) return call
        console.log('ask', String(key), typeof args[0] === 'number' || typeof args[0] === 'string' ? args[0] : '')
        call.then(() => console.log('got', String(key)), (error: Error) => console.log('failed', String(key), error.message))
        return call
      },
    }) as PrivateVault
    vault = mine
    const echo = softEcho(smallBackup())
    let reads = 0
    echo.before = (command) => {
      if (command.name !== 'nand' || ++reads !== holdAt) return
      lab.held = true
      return new Promise<void>((resolve) => {
        release = resolve
      })
    }
    try {
      const reading = await capture({ rules, od: echo.od, boot: BOOT, vault: mine, signed: signature.signed, open: releaseFiles(signature) })
      const sealed = await reading.seal(reading.former ?? unitFiles(seed))
      const verdict = await mine.check(sealed.expected)
      const digest = await mine.digest(await mine.file())
      return { ok: true, size: verdict.size, sha256: digest.sha256, checked: verdict.sha256, gets: echo.asked.filter(({ name, words }) => name === 'get' && words[2] === '0').length, former: reading.former !== null }
    } catch (error) {
      const { code, message } = error as { code?: string; message: string }
      return { ok: false, code: code ?? 'none', message }
    }
  },
  save: async () => {
    const link = document.querySelector<HTMLAnchorElement>('#save') as HTMLAnchorElement
    link.href = URL.createObjectURL(await (vault as PrivateVault).file())
    link.download = 'backup.tar'
    link.click()
  },
  remove: async () => {
    await (vault as PrivateVault).remove()
  },
}

document.addEventListener('securitypolicyviolation', (event) => lab.violations.push(event.violatedDirective))
Object.assign(window, { lab })

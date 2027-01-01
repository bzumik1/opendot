import type { SimpleDo } from '../src/core/backend'
import type { Contact, Way } from '../src/core/contact'
import type { Phase } from '../src/core/gate'
import type { ReleaseFiles, WebClient } from '../src/core/web/parts'
import { openWeb } from '../src/core/web/engine'
import { chosenFile } from '../src/host/chosen'
import { openSession } from '../src/host/session'
import { openVault } from '../src/host/vault'
import { keeper } from '../src/host/vault.worker'
import { fakeClock, flush } from './fake-clock'
import { releaseFiles } from './release-kit'
import { channelTo, fakeShelf } from './vault-shelf'
import { World, type Unit } from './web-world'

export const CONFIRM = ['unit', 'cable', 'only', 'power', 'stay', 'loss']
export const WIFI = { ssid: 'Test Network', password: 'a long passphrase' }

const STUCK = 300000
const PLUG_AT = 3000
const PICK_AT = 5300

class FileInput extends EventTarget {
  readonly type = 'file'
  readonly files: Blob[]
  constructor(file: Blob) {
    super()
    this.files = [file]
  }
}

export const pick = async (file: Blob) => {
  const input = new FileInput(new File([await file.arrayBuffer()], 'saved.tar'))
  let seen = new Event('change')
  input.addEventListener('change', (event) => {
    seen = event
  })
  input.dispatchEvent(seen)
  return chosenFile(seen)
}

export interface Options {
  way?: Way
  serialNumber?: boolean
  note?: Phase | null
  keys?: string[]
  release?: (files: ReleaseFiles) => ReleaseFiles | Promise<ReleaseFiles>
  kept?: { shelf: ReturnType<typeof fakeShelf>; record: { text: string | null } }
}

export const webRig = (unit: Unit, { way = 'countin', serialNumber = true, note = null, keys, release = (files) => files, kept }: Options = {}) => {
  const clock = fakeClock()
  const world = new World(unit, clock, way === 'countin' ? 'firefox' : 'chrome', serialNumber)
  const rules = keys ? { ...unit.rules, releaseKeys: keys } : unit.rules
  const shelf = kept?.shelf ?? fakeShelf()
  const saved: Blob[] = []
  const record = kept?.record ?? { text: note as string | null }
  let keeping: ReturnType<typeof channelTo> | null = null
  const storing = { before: async (_phase: string): Promise<void> => {} }
  const env = { navigator: { locks: { request: async (_name: string, _options: unknown, run: (lock: object) => Promise<void> | void) => run({}) } } }
  const session = () => openSession(env, {
    rules,
    download: (file) => void saved.push(file),
    record: { read: async () => record.text, write: async (phase) => {
      await storing.before(phase)
      record.text = phase
    } },
    vault: () => openVault(() => {
      const view = shelf.view()
      keeping = channelTo(keeper(view, rules), view.release)
      return keeping
    }),
  })
  const client: WebClient = openWeb({
    rules, way, clock, tuning: unit.tuning, cable: world.cable, session,
    release: async (progress) => {
      progress(1, 1)
      return release(releaseFiles(unit.rules, unit.kit()))
    },
  })
  const simple = () => client.snapshot().simple as NonNullable<ReturnType<WebClient['snapshot']>['simple']>
  const go = (wanted: SimpleDo): Promise<string | null> => client.act({ type: 'simple', rev: simple().rev, do: wanted })

  const person = { presses: true, plugs: true, cuts: true, allows: true, seen: [] as string[] }
  let handled = ''
  let tried = false
  let turn = 0

  const byHand = (contact: Contact): boolean => {
    const { phase, misses } = contact.view()
    const now = `${turn}/${phase}/${misses}`
    if (phase === 'asking' && way === 'countin' && world.serial.asking()) return world.serial.allow()
    if (now === handled) return false
    const act: Partial<Record<typeof phase, () => void>> = {
      ready: () => {
        contact.count()
        clock.after(PLUG_AT, () => world.give())
      },
      click: () => contact.click(),
      pick: () => {
        contact.pick()
        clock.after(PLUG_AT, () => {
          world.give()
          clock.after(PICK_AT, () => void world.serial.pick())
        })
      },
      plug: () => {
        if (person.plugs) world.give()
      },
    }
    if (!act[phase]) return false
    handled = now
    act[phase]()
    return true
  }

  const attend = (): boolean => {
    const { plug, web } = simple()
    if (!web?.allow) tried = false
    if (web?.allow && person.allows && (!tried || world.shows(web.allow))) {
      tried = true
      void go({ go: 'allow' })
      return true
    }
    if (!plug) return false
    if (plug.phase === 'unplug') {
      if (!person.cuts || (world.powered === false && !person.presses)) return false
      if (world.powered) world.cut()
      if (person.presses) {
        turn += 1
        if (web?.contact) web.contact.unplugged()
        else void go({ go: 'unplugged' })
      }
      return true
    }
    if (web?.contact) return byHand(web.contact)
    if (plug.phase !== 'replug' || world.powered || !person.plugs) return false
    world.give()
    return true
  }

  const drive = async <T>(work: Promise<T>): Promise<T> => {
    let settled = false
    void work.then(() => (settled = true), () => (settled = true))
    let since = Date.now()
    const stop = client.subscribe(() => (since = Date.now()))
    try {
      return await following(work, () => settled, () => since)
    } finally {
      stop()
    }
  }

  const following = async <T>(work: Promise<T>, settled: () => boolean, since: () => number): Promise<T> => {
    for (;;) {
      await flush()
      if (settled()) return work
      const { screen, plug } = simple()
      const at = `${screen}${plug ? `/${plug.why}/${plug.phase}` : ''}`
      if (person.seen.at(-1) !== at) person.seen.push(at)
      if (world.look() || attend()) continue
      if (world.talking && screen !== 'plug') {
        if (Date.now() - since() > STUCK) throw new Error(`stuck at ${at}`)
        await new Promise((resolve) => setTimeout(resolve, 2))
      } else if (!(await clock.step())) throw new Error(`nothing left to wait for at ${at}`)
    }
  }

  const act = (wanted: SimpleDo): Promise<string | null> => drive(go(wanted))
  const lastSaved = (): Blob => saved.at(-1) as Blob

  const toSecond = async (): Promise<void> => {
    await act({ go: 'check', confirm: CONFIRM })
    await act({ go: 'backup' })
    await act({ go: 'install', ...WIFI })
  }

  const show = async (file: Blob = lastSaved()): Promise<string | null> => act({ go: 'show', file: await pick(file) })

  const install = async (): Promise<void> => {
    await toSecond()
    await act({ go: 'save' })
    await show()
  }

  const breakStorage = (): void => keeping?.onerror?.({})

  return { unit, world, clock, client, simple, go, act, drive, person, saved, record, storing, breakStorage, shelf, toSecond, show, install, rules }
}

export type WebRig = ReturnType<typeof webRig>

export const codeOf = (work: Promise<unknown>): Promise<string> =>
  work.then(() => 'passed', (error: { code?: string; message?: string }) => error.code ?? String(error))

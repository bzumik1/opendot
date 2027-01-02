import { expect, type Page, type WebSocketRoute } from '@playwright/test'
import type { Action, Simple, Snapshot } from '../src/core/backend'

const port = Number(process.env.OPENDOT_TEST_PORT ?? 4173) + 1
const CODE = 'A'.repeat(43)
export const KEY = `${'q2V0'.repeat(10)}abc=`

export const state = (over: Partial<Simple> & Pick<Simple, 'screen' | 'stage'>): Simple => ({
  rev: 1,
  release: { state: 'ready', name: '1.0', done: 0, total: 0 },
  plug: null,
  work: null,
  disks: [],
  copied: 'none',
  problem: null,
  result: null,
  canRestore: false,
  untouched: true,
  restoring: false,
  recovery: false,
  resumed: false,
  details: ['step 1', 'step 2'],
  ...over,
})

export const plug = (stage: Simple['stage'], why: NonNullable<Simple['plug']>['why'], phase: NonNullable<Simple['plug']>['phase'], seconds = 7, over: Partial<Simple> = {}): Simple =>
  state({ screen: 'plug', stage, plug: { why, phase, seconds: phase === 'replug' ? 112 : seconds }, ...over })

export const working = (stage: Simple['stage'], part: NonNullable<Simple['work']>['part'], overall: number, writing = false, over: Partial<Simple> = {}): Simple =>
  state({ screen: 'working', stage, work: { part, done: 0, total: 0, overall, writing }, ...over })

export const disks = [
  { id: 'a', name: 'USB stick', free: 61_200_000_000 },
  { id: 'b', name: 'Backup disk', free: 812_000_000_000 },
]

const present = {
  version: 1,
  host: 'companion',
  folder: 'session',
  second: null,
  nonce: '0123456789abcdef',
  at: 'a',
  mode: 'forward',
  position: 0,
  rollback: null,
  started: false,
  canRollback: false,
  canGoBack: false,
  error: null,
  log: [],
  verified: [],
  seq: null,
  flasher: false,
  versions: [],
  approved: false,
  uboots: [],
  pair: false,
  releases: null,
  keys: null,
  keyFiles: [],
  helper: [],
  unconfirmed: [],
  mirror: 'none',
  kept: true,
  first: null,
  barred: false,
  stamped: null,
  seen: null,
}

type ExpertUpdate = Partial<Pick<Snapshot, 'log' | 'busy' | 'error'>>

export interface Mock {
  actions: Action[]
  show(simple: Simple): Promise<void>
  reply(handler: (action: Action) => Simple | null): void
  refuse(code: string): void
  expert(update?: ExpertUpdate): void
  hold(): void
  answer(count?: number): void
  drop(code: number): Promise<void>
  renew(simple: Simple): void
  open(): Promise<void>
}

export const mockCompanion = async (page: Page, first: Simple, options: { demo?: boolean; lang?: string } = {}): Promise<Mock> => {
  let socket: WebSocketRoute | null = null
  let current: Simple | null = first
  let rev = first.rev
  let handler: (action: Action) => Simple | null = () => null
  const actions: Action[] = []
  let refused: string | null = null
  let failure: Snapshot['error'] = null
  let nonce = present.nonce
  let held: string[] | null = null
  const demo = options.demo ? { scenario: 'ready', trouble: null, mac: '', published: { a: '', b: '' } } : null
  const push = (update?: ExpertUpdate): void => socket?.send(JSON.stringify({ type: 'snapshot', snapshot: { ...present, nonce, busy: null, link: 'none', demo, simple: current, language: null, error: failure, ...update } }))
  const key = (simple: Simple | null): string => JSON.stringify([simple?.screen, simple?.plug?.why ?? null, simple?.problem ?? null])
  const set = (simple: Simple): void => {
    if (key(simple) !== key(current)) rev += 1
    current = { ...simple, rev }
    push()
  }
  await page.route('**/api/token', (route) => route.fulfill({ json: { token: 'B'.repeat(43) } }))
  await page.routeWebSocket('**/api/session', (ws) => {
    socket = ws
    ws.onMessage((raw) => {
      const message = JSON.parse(String(raw)) as { type: string; id: number; action: Action }
      if (message.type === 'auth') {
        ws.send(JSON.stringify({ type: 'page', id: 'C'.repeat(43) }))
        push()
        return
      }
      actions.push(message.action)
      const next = message.action.type === 'simple' ? handler(message.action) : null
      if (next) set(next)
      const error = refused === null ? undefined : { code: refused, text: 'refused' }
      refused = null
      const result = JSON.stringify({ type: 'result', id: message.id, error, value: message.action.type === 'reveal' ? KEY : null })
      if (held) held.push(result)
      else ws.send(result)
    })
  })
  return {
    actions,
    show: async (simple) => {
      set(simple)
    },
    reply: (next) => {
      handler = next
    },
    expert: ({ error = null, ...update } = {}) => {
      current = null
      failure = error
      push(update)
    },
    refuse: (code) => {
      refused = code
    },
    hold: () => {
      held = []
    },
    answer: (count) => {
      for (const result of held?.splice(0, count ?? held.length) ?? []) socket?.send(result)
      if (count === undefined) held = null
    },
    drop: async (code) => {
      await socket?.close({ code })
    },
    renew: (simple) => {
      nonce = 'fedcba9876543210'
      set(simple)
    },
    open: async () => {
      const query = options.lang ? `?lang=${options.lang}` : ''
      await page.goto(`http://127.0.0.1:${port}/${query}#code=${CODE}`)
      await expect(page.locator('#stage-title')).toBeVisible()
      await expect(page.locator('.technical')).toBeVisible()
    },
  }
}

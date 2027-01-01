import { send, type RamImage, type Started } from './bl2usb'
import { realClock, type Clock } from './clock'
import type { Port } from './od1'
import { Stop } from './stop'

export const REST_SECONDS = 10
export const BEAT = 1000
export const CLICK_FROM = 700
export const LEAD = 5350
export const MISSES = 5

const ARMED: Phase[] = ['pick', 'asking', 'closed', 'plug']
const SILENT_MISSES = 2
const OPEN_WAIT = 3000

export type Way = 'countin' | 'dialog'
export type Permission = 'unknown' | 'asking' | 'allowed' | 'lasting' | 'lost'

export interface Hands<Handle> {
  permission(): Permission
  request(): Promise<Handle | null>
  arrivals(listener: (handle: Handle) => void): () => void
  open(handle: Handle): Promise<Port>
  forget(): void
}

export type Phase = 'check' | 'off' | 'rest' | 'ready' | 'count' | 'click' | 'hold' | 'pick' | 'asking' | 'closed' | 'plug' | 'sending' | 'missed' | 'help' | 'forgotten' | 'sent'

export type Miss = 'late' | 'gone' | 'blocked' | 'busy' | 'failed' | 'silent'

export interface View {
  phase: Phase
  seconds: number
  beat: number
  done: number
  total: number
  misses: number
  miss: Miss | null
  leftover: boolean
  started: Started | null
  fault: { code: string; text: string } | null
}

export interface Contact {
  view(): View
  subscribe(listener: () => void): () => void
  begin(): void
  unplugged(): void
  count(): void
  click(): void
  pick(): void
  nothing(): void
  again(): void
  dispose(): void
}

export const contact = <Handle>(way: Way, hands: Hands<Handle>, image: RamImage, clock: Clock = realClock): Contact => {
  let view: View = { phase: 'check', seconds: 0, beat: 3, done: 0, total: 0, misses: 0, miss: null, leftover: false, started: null, fault: null }
  const listeners = new Set<() => void>()
  let timers: (() => void)[] = []
  let port: Port | null = null
  let busy = false
  let asking = false
  let disposed = false
  let silent = 0

  const show = (change: Partial<View>): void => {
    if (disposed) return
    view = { ...view, ...change }
    for (const listener of listeners) listener()
  }
  const quiet = (): void => {
    for (const stop of timers) stop()
    timers = []
  }
  const later = (ms: number, run: () => void): void => void timers.push(clock.after(ms, run))
  const enter = (phase: Phase, change: Partial<View> = {}): void => {
    quiet()
    show({ phase, ...change })
  }
  const known = (): boolean => hands.permission() === 'lasting' || (way === 'countin' && hands.permission() === 'allowed')

  const miss = (reason: Miss, fault: View['fault'] = null, phase: Phase = 'missed'): void => {
    const misses = view.misses + 1
    enter(misses >= MISSES ? 'help' : phase, { misses, miss: reason, fault })
  }

  const open = async (handle: Handle): Promise<Port> => {
    const opening = hands.open(handle)
    const opened = await new Promise<Port | null>((resolve, reject) => {
      const stop = clock.after(OPEN_WAIT, () => resolve(null))
      opening.then(resolve, reject).finally(stop)
    })
    if (opened) return opened
    void opening.then((late) => late.close()).catch(() => {})
    throw new Stop('E_SERIAL', 'The serial port did not open in time.')
  }

  const rested = (): void => enter(known() ? 'plug' : way === 'countin' ? 'ready' : 'pick')

  const rest = (left: number): void => {
    show({ seconds: left })
    if (left === 0) rested()
    else later(1000, () => rest(left - 1))
  }

  const attempt = async (handle: Handle, granted: boolean): Promise<void> => {
    if (busy || disposed || !ARMED.includes(view.phase)) return
    busy = true
    silent = 0
    enter('sending', { done: 0, total: image.size, fault: null, leftover: asking })
    try {
      let opened: Port
      try {
        opened = await open(handle)
      } catch {
        if (!granted) miss('busy')
        else if (way === 'dialog') miss('gone')
        else enter('off', { fault: null })
        return
      }
      if (disposed) {
        await opened.close()
        return
      }
      port = opened
      try {
        const started = await send(opened, image, (done, total) => show({ done, total }), clock)
        enter('sent', { started })
      } catch (error) {
        const stop = error instanceof Stop ? error : new Stop('E_BL2', 'The image could not be sent.')
        miss('failed', { code: stop.code, text: stop.message })
      } finally {
        port = null
        void opened.close()
      }
    } finally {
      busy = false
    }
  }

  const ask = async (): Promise<void> => {
    if (asking) {
      enter('asking', { fault: null, leftover: false })
      return
    }
    asking = true
    const request = hands.request()
    enter('asking', { fault: null })
    let handle: Handle | null = null
    try {
      handle = await request
    } catch {
      handle = null
    }
    asking = false
    if (view.leftover) show({ leftover: false })
    if (disposed || view.phase !== 'asking' || busy) return
    if (handle !== null) await attempt(handle, true)
    else if (way === 'dialog') enter('closed')
    else miss('blocked')
  }

  const stopListening = hands.arrivals((handle) => void attempt(handle, false))

  const from = (phase: Phase): boolean => !disposed && view.phase === phase

  return {
    view: () => view,
    subscribe: (listener) => {
      listeners.add(listener)
      return () => void listeners.delete(listener)
    },
    begin: () => {
      if (from('check')) enter('off')
    },
    unplugged: () => {
      if (!from('off')) return
      enter('rest')
      rest(REST_SECONDS)
    },
    count: () => {
      if (!from('ready')) return
      enter('count', { beat: 3 })
      later(BEAT, () => show({ beat: 2 }))
      later(2 * BEAT, () => show({ beat: 1 }))
      later(3 * BEAT, () => show({ beat: 0 }))
      later(3 * BEAT + CLICK_FROM, () => show({ phase: 'click', seconds: Math.floor((LEAD - CLICK_FROM) / 1000) }))
      for (let left = Math.floor((LEAD - CLICK_FROM) / 1000) - 1; left > 0; left--) {
        later(3 * BEAT + LEAD - left * 1000, () => show({ seconds: left }))
      }
      later(3 * BEAT + LEAD, () => {
        if (view.phase === 'hold') void ask()
        else miss('late')
      })
    },
    click: () => {
      if (from('click')) show({ phase: 'hold' })
    },
    pick: () => {
      if (from('pick') || from('closed')) void ask()
    },
    nothing: () => {
      if (from('closed')) miss('gone')
      if (!from('plug')) return
      silent += 1
      if (hands.permission() === 'lasting' && silent < SILENT_MISSES) {
        miss('silent')
        return
      }
      silent = 0
      hands.forget()
      miss('silent', null, 'forgotten')
    },
    again: () => {
      if (from('help')) enter('off', { misses: 0, miss: null, fault: null })
      else if (from('missed') || from('forgotten')) enter('off', { miss: null, fault: null })
    },
    dispose: () => {
      quiet()
      disposed = true
      stopListening()
      listeners.clear()
      void port?.close()
    },
  }
}

import { createContext } from 'preact'
import { useContext, useEffect, useRef, useState } from 'preact/hooks'
import type { Action, Snapshot } from '../core/backend'
import type { Source } from '../core/store'
import type { Hosts, Session } from '../host/types'

export interface Problem {
  code: string
  text: string
}

export interface App {
  snap: Snapshot
  session: Session
  hosts: Hosts
  pending: boolean
  busy: boolean
  run(action: Action): Promise<{ ok: boolean; value: string | null }>
  put(files: { role: string; source: Source }[]): Promise<boolean>
  fail(problem: Problem | null): void
}

export const AppContext = createContext<App | null>(null)

export const useApp = (): App => {
  const app = useContext(AppContext)
  if (!app) throw new Error('no session')
  return app
}

export const useThrottled = <T,>(value: T, ms: number): T => {
  const [shown, setShown] = useState(value)
  const last = useRef(0)
  const timer = useRef<number | undefined>(undefined)
  useEffect(() => {
    const wait = last.current + ms - Date.now()
    window.clearTimeout(timer.current)
    if (wait <= 0) {
      last.current = Date.now()
      setShown(value)
    } else {
      timer.current = window.setTimeout(() => {
        last.current = Date.now()
        setShown(value)
      }, wait)
    }
    return () => window.clearTimeout(timer.current)
  }, [value, ms])
  return shown
}

export const useSpeed = (label: string | null, done: number): number | null => {
  const samples = useRef<{ label: string | null; at: number; done: number }[]>([])
  const [rate, setRate] = useState<number | null>(null)
  useEffect(() => {
    if (label === null) {
      samples.current = []
      setRate(null)
      return
    }
    const list = samples.current
    const last = list[list.length - 1]
    if (last && (last.label !== label || done < last.done)) list.length = 0
    list.push({ label, at: Date.now(), done })
    const horizon = Date.now() - 30000
    while (list.length > 2 && (list[0] as { at: number }).at < horizon) list.shift()
    const first = list[0] as { at: number; done: number }
    const span = (Date.now() - first.at) / 1000
    setRate(span >= 3 && done > first.done ? (done - first.done) / span : null)
  }, [label, done])
  return rate
}

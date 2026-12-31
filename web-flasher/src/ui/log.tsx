import type { JSX } from 'preact'
import { useEffect, useId, useRef } from 'preact/hooks'
import { offerDownload } from '../host/storage'
import { Button } from './kit'
import { useApp } from './hooks'
import { sessionReport } from './session-report'
import { t } from './text'

const nameAt = (now: Date): string => `opendot-session-report-${now.toISOString().slice(0, 19).replace(/[:T]/g, '-')}.txt`

export const LogPanel = (): JSX.Element => {
  const { snap, hosts } = useApp()
  const id = useId()
  const box = useRef<HTMLPreElement | null>(null)
  const text = snap.log.length > 0 ? snap.log.join('\n') : t.log.empty
  useEffect(() => {
    if (box.current) box.current.scrollTop = box.current.scrollHeight
  }, [text])
  const save = (): void => {
    const now = new Date()
    const { system, browser } = hosts.capabilities()
    const report = sessionReport(snap, now, `${system}, ${browser}`)
    offerDownload(document, URL)(nameAt(now), new Blob([report], { type: 'text/plain' }))
  }
  return (
    <details class="log">
      <summary>{t.log.title}</summary>
      <p id={id} class="offscreen">
        {t.log.label}
      </p>
      <pre ref={box} tabIndex={0} aria-labelledby={id}>
        {text}
      </pre>
      <Button onClick={save}>{t.log.save}</Button>
      <p class="help">{t.log.help}</p>
    </details>
  )
}

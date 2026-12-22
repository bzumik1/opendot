import type { JSX } from 'preact'
import { useState } from 'preact/hooks'
import { Button, FilePick } from './kit'
import { fileSource } from './format'
import { useApp } from './hooks'
import { t } from './text'

export const Connect = (props: { need: 'serial' | 'fastboot' }): JSX.Element => {
  const { snap, run, put, busy } = useApp()
  const [loaded, setLoaded] = useState(false)
  const { need } = props
  if (snap.link === need) {
    return (
      <div class="panel">
        <p class="ok" role="status">
          {need === 'serial' ? t.connect.serialConnected : t.connect.fastbootConnected}
        </p>
        <Button disabled={busy} onClick={() => void run({ type: 'unlink' })}>
          {t.connect.disconnect}
        </Button>
      </div>
    )
  }
  if (snap.link === 'fastboot') {
    return (
      <div class="panel">
        <p class="ok" role="status">
          {t.connect.fastbootConnected}
        </p>
        <p>{t.connect.loadAfter}</p>
        <Button
          primary
          disabled={busy}
          onClick={async () => {
            const result = await run({ type: 'boot' })
            if (result.ok) setLoaded(true)
          }}
        >
          {t.connect.load}
        </Button>
        <Button disabled={busy} onClick={() => void run({ type: 'unlink' })}>
          {t.connect.disconnect}
        </Button>
      </div>
    )
  }
  const link = (kind: 'fastboot' | 'serial') => () => void run({ type: 'link', link: kind })
  if (need === 'fastboot') {
    return (
      <div class="panel">
        <p>{t.connect.own}</p>
        <p>{t.connect.own2}</p>
        <Button primary disabled={busy} onClick={link('fastboot')}>
          {t.connect.fastboot}
        </Button>
      </div>
    )
  }
  const flasher = (
    <>
      {snap.flasher ? (
        <p class="ok">{t.connect.flasherHave}</p>
      ) : (
        <FilePick
          label={t.connect.flasherChoose}
          disabled={busy}
          onFiles={(files) => void put(files.slice(0, 1).map((file) => ({ role: 'flasher', source: fileSource(file) })))}
        />
      )}
      <p>{t.connect.own}</p>
      <p>{t.connect.own2}</p>
      <Button primary={!snap.started} disabled={busy || !snap.flasher} onClick={link('fastboot')}>
        {t.connect.fastboot}
      </Button>
    </>
  )
  if (snap.started) {
    return (
      <div class="panel">
        <p class="warning">{t.connect.running}</p>
        <Button primary disabled={busy} onClick={link('serial')}>
          {t.connect.runningGo}
        </Button>
        <details>
          <summary>{t.connect.dead}</summary>
          <p>{t.connect.deadHelp}</p>
          {flasher}
        </details>
      </div>
    )
  }
  return (
    <div class="panel">
      <p>{t.connect.intro}</p>
      {loaded ? (
        <>
          <p>{t.connect.loadAfter}</p>
          <Button primary disabled={busy} onClick={link('serial')}>
            {t.connect.serial}
          </Button>
        </>
      ) : (
        <>
          {flasher}
          <details>
            <summary>{t.connect.already}</summary>
            <Button disabled={busy} onClick={link('serial')}>
              {t.connect.serial}
            </Button>
          </details>
        </>
      )}
    </div>
  )
}

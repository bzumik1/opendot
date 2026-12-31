import { render, type JSX } from 'preact'
import { useEffect, useState } from 'preact/hooks'
import type { Client } from '../../src/core/backend'
import { contact } from '../../src/core/contact'
import { plan } from '../../src/core/plan'
import { offer } from '../../src/core/release'
import { View } from '../../src/core/web/view'
import { contactWay } from '../../src/host/capabilities'
import { hosts, startLanguage } from '../../src/host/index'
import { bundledRelease } from '../../src/host/release'
import { webSerial } from '../../src/host/web-serial'
import { initialLanguage, langFor, LangContext } from '../../src/ui/lang'
import { SimpleSession } from '../../src/ui/simple/session'
import '../../src/ui/style.css'
import '../../src/ui/simple/simple.css'

const machine = hosts.capabilities()
const way = contactWay(machine)
const offered = offer(plan, bundledRelease())
if (!way || offered.kind !== 'ready') throw new Error('the test page has nothing to show')

const view = new View()
view.phase = 'connect'
view.plug({ why: 'connect', phase: 'unplug', seconds: 0 }, contact(way, webSerial(navigator.serial), offered.image))
const client: Client = {
  wifi: null,
  snapshot: () => view.snapshot,
  subscribe: (listener) => view.subscribe(listener),
  act: async () => null,
  putFile: async () => {},
}

const Page = (): JSX.Element | null => {
  const [language, setLanguage] = useState(() => initialLanguage(startLanguage))
  useEffect(() => void (document.documentElement.lang = language), [language])
  const { snapshot } = view
  if (!snapshot.simple) return null
  return (
    <LangContext.Provider value={langFor(language, setLanguage)}>
      <SimpleSession client={client} snap={snapshot} simple={snapshot.simple} lost={null} machine={machine} />
    </LangContext.Provider>
  )
}

render(<Page />, document.getElementById('app') as HTMLElement)

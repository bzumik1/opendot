import { realClock } from '../core/clock'
import type { Way } from '../core/contact'
import { plan } from '../core/plan'
import type { Bundled } from '../core/release'
import { openWeb } from '../core/web/engine'
import type { WebClient } from '../core/web/parts'
import { releaseLoader } from '../core/web/release'
import { webCable } from './cable'
import { pageFiles } from './files'
import type { LockEnvironment } from './guard'
import { openSession } from './session'
import { offerDownload } from './storage'

export const openInstaller = (way: Way, bundled: Bundled | null): WebClient => {
  const offer = offerDownload(document, URL)
  return openWeb({
    rules: plan,
    way,
    clock: realClock,
    tuning: {},
    cable: webCable(navigator.serial, plan),
    release: releaseLoader(plan, bundled, pageFiles),
    session: () => openSession(window as unknown as LockEnvironment, { rules: plan, download: (file, name) => offer(name, file) }),
  })
}

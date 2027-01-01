import type { PlugPhase, PlugWhy } from '../backend'
import { concat, random } from '../bytes'
import { contact, type Phase as ContactPhase } from '../contact'
import { Od1, type Hello } from '../od1'
import { Ol1 } from '../ol1'
import { Stop } from '../stop'
import { bytesSource } from '../store'
import type { Run } from './run'

export const UNPLUG_LIMIT = 600000
const PLUG_LIMIT = 120000
const LOADER_LIMIT = 60000
const INSTALLER_LIMIT = 120000
const DRAW_LIMIT = 65536
const ARMED = ['no deadman, the watchdog is fed until a reset', 'watchdog open, fed every 5 s']
const UNFED = 'watchdog not fed'

const SHOWN: Partial<Record<ContactPhase, PlugPhase>> = { check: 'unplug', off: 'unplug', rest: 'wait', sending: 'found', sent: 'found' }
const MISSED: ContactPhase[] = ['closed', 'missed', 'help', 'forgotten']
const DARK: ContactPhase[] = ['off', 'rest']
const UNANSWERED = ['E_LINK', 'E_TIMEOUT', 'E_LOADER', 'E_SHELL']

const power = (message: string): Stop => new Stop('E_POWER', message)

const unseen = (message: string) => (): Stop => new Stop('E_BL2', message)

export const notCut = (): Stop => power('The power of the Echo was not cut.')

const noLoader = unseen('The Echo did not come back over USB.')
const noInstaller = unseen('The installer system did not start.')
const missed = unseen('The Echo was not seen when the power came back.')

const answered = async <T>(work: Promise<T>, otherwise: () => Stop): Promise<T> => {
  try {
    return await work
  } catch (error) {
    throw error instanceof Stop && UNANSWERED.includes(error.code) ? otherwise() : error
  }
}

export const sendLoader = async (run: Run, why: PlugWhy, gapless: boolean): Promise<void> => {
  const { way, clock, cable } = run.outside
  const made = contact(way, cable.factory, run.get('files').image, clock)
  const shown = { ...made, unplugged: () => run.press?.() }
  let cancel = (): void => {}
  let stopArrivals = (): void => {}
  let last: ContactPhase | null = null
  const sent = new Promise<void>((resolve, reject) => {
    const entered = (phase: ContactPhase): void => {
      cancel()
      if (phase === 'off') {
        cancel = clock.after(UNPLUG_LIMIT, () => reject(notCut()))
        void run.powerGone().then(() => made.unplugged())
      }
      if (phase === 'plug' && gapless) cancel = clock.after(PLUG_LIMIT, () => reject(missed()))
      if (phase === 'sent') resolve()
      if (gapless && MISSED.includes(phase)) reject(missed())
    }
    const look = (): void => {
      const { phase, seconds } = made.view()
      run.view.plug({ why, phase: SHOWN[phase] ?? 'replug', seconds: phase === 'rest' ? seconds : 0 }, shown)
      if (phase === last) return
      last = phase
      entered(phase)
    }
    made.subscribe(look)
    stopArrivals = cable.factory.arrivals(() => {
      if (gapless && DARK.includes(made.view().phase)) reject(power('The power of the Echo came back too early.'))
    })
    made.begin()
  })
  try {
    await run.until(sent)
  } finally {
    cancel()
    stopArrivals()
    made.dispose()
    run.press = null
  }
}

export const greetLoader = async (run: Run): Promise<Ol1> => {
  run.view.work('loader')
  const loader = new Ol1(await run.reach('loader', LOADER_LIMIT, noLoader), run.outside.clock)
  const hello = await answered(run.until(loader.hello()), noLoader)
  if (hello.nand !== 'untouched' || run.loaders.has(hello.boot)) throw power('The Echo was not started anew.')
  run.loaders.add(hello.boot)
  run.held.loader = loader
  return loader
}

const bootInstaller = async (run: Run): Promise<Hello> => {
  const { rules, tuning } = run.outside
  const loader = await greetLoader(run)
  run.view.work('flasher')
  const image = await run.get('files').open('flasher')
  const sum = await answered(loader.load(image, rules.flasherFits, (done, total) => run.view.work('flasher', done, total)), noInstaller)
  if (sum !== run.listed('flasher')) throw new Stop('E_HASH', 'The installer system is not the one of this release.')
  await answered(loader.boot(sum), noInstaller)
  const od = new Od1(await run.reach('installer', INSTALLER_LIMIT, noInstaller), tuning)
  const hello = await answered(od.probe().then(() => od.start()), noInstaller)
  run.held.od = od
  return hello
}

const examine = async (run: Run, hello: Hello): Promise<void> => {
  const { device, limits } = run.outside.rules
  const od = run.get('od')
  if (run.starts.includes(hello.boot)) throw power('The Echo was not started anew.')
  if (hello.attached || hello.rolling !== null || hello.job !== 'none') throw power('The flash is already open. Cut the power.')
  for (const line of ARMED) {
    if (!(await od.logHolds(line))) throw new Stop('E_DEVICE', 'The installer system did not arm its watchdog.')
  }
  if (await od.logHolds(UNFED)) throw new Stop('E_DEVICE', 'The installer system does not feed the watchdog. The Echo will restart by itself.')
  const mtds = await od.mtds()
  const guarded = mtds.every(({ index, flags }) => flags === (index === device.ubiMtd ? '0x400' : '0x0'))
  if (mtds.length !== device.mtdCount || !guarded) throw new Stop('E_DEVICE', 'The flash of this Echo is not laid out as expected.')
  const pieces = Array.from({ length: Math.ceil(limits.getChunk / DRAW_LIMIT) }, () => random(DRAW_LIMIT))
  const data = concat(...pieces).slice(0, limits.getChunk)
  await od.remove('echo')
  const sum = await od.put('echo', bytesSource(data))
  await od.get('echo', data.length, sum)
  await od.remove('echo')
}

export const start = async (run: Run, why: PlugWhy, gapless: boolean): Promise<void> => {
  await sendLoader(run, why, gapless)
  const hello = await bootInstaller(run)
  await examine(run, hello)
  await run.get('session').connect(run.get('od'), gapless)
  run.starts.push(hello.boot)
}

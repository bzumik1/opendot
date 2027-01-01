import type { PlugWhy, Simple } from '../backend'
import { nonce, sha, text } from '../bytes'
import { fdtSize } from '../fdt'
import { macHash } from '../keys'
import { FIT } from '../package'
import type { Slot } from '../plan'
import { judgeReport, parseReport, reportCommand, type Report } from '../report'
import { Stop } from '../stop'
import { Console } from './console'
import type { Run } from './run'
import { notCut, UNPLUG_LIMIT } from './start'

const OFF_SECONDS = 10
const SECOND = 1000
const BOOT_GRACE = 30
const POLL = 10000
const REPORT_LIMIT = 600000
export const RETURN_LIMIT = 1500000
const MARKER = /OPENDOT-REPORT 1 [0-9a-f]{16} /

interface Heard {
  report: Report
  nonce: string
}

interface Wanted {
  slot: Slot
  trial: 0 | 1
  reasons: string[]
}

type Reserve = NonNullable<Simple['result']>['reserve']

const FIRST: Wanted = { slot: 'b', trial: 0, reasons: ['normal'] }
const TRIAL: Wanted = { slot: 'a', trial: 1, reasons: ['trial'] }
const BACK: Wanted = { slot: 'b', trial: 0, reasons: ['normal', 'trial-failed'] }

const unconfirmed = (): Stop =>
  new Stop('E_RETURN', 'We could not confirm that the Echo returned to its normal system. Keep the USB cable connected. Do not repeat the test.')

const wrongState = (error: unknown): never => {
  throw error instanceof Stop ? new Stop('E_FLASHSTATE', error.message) : error
}

const macOf = (run: Run): string => text(run.get('access')['access/wlan-mac']).trim()

const hostName = (mac: string): string => `opendot-${mac.toLowerCase().replace(/[^0-9a-f]/g, '').slice(-6)}`

const plainStart = async (run: Run, why: PlugWhy): Promise<void> => {
  run.view.plug({ why, phase: 'unplug', seconds: 0 })
  try {
    await run.until(run.powerGone(), UNPLUG_LIMIT, notCut)
  } finally {
    run.press = null
  }
  run.unlink()
  for (let left = OFF_SECONDS; left > 0; left--) {
    run.view.plug({ why, phase: 'wait', seconds: left })
    await run.sleep(SECOND)
  }
  run.view.plug({ why, phase: 'replug', seconds: BOOT_GRACE })
  await run.sleep(BOOT_GRACE * SECOND)
  run.view.work('starting')
}

const ask = async (run: Run, command: string, end: number): Promise<string | null> => {
  const { clock } = run.outside
  try {
    if (!run.linked()) {
      const left = Math.max(0, end - clock.now())
      run.console = new Console(await run.reach('opendot', left, unconfirmed, left), clock)
    }
    return await run.until((run.console as Console).run(command))
  } catch {
    run.unlink()
    run.alive()
    return null
  }
}

const hear = async (run: Run, end: number): Promise<Heard | null> => {
  const own = nonce()
  const answer = await ask(run, reportCommand(own), end)
  if (answer === null || !MARKER.test(answer)) return null
  try {
    return { report: parseReport(answer, own), nonce: own }
  } catch (error) {
    return wrongState(error)
  }
}

const judge = async (run: Run, { report, nonce: own }: Heard, { slot, trial, reasons }: Wanted, again?: string): Promise<void> => {
  const image = await run.role(FIT)
  const fit = sha(image.subarray(0, fdtSize(image)))
  const { a, b } = run.get('files').stamps
  try {
    judgeReport(
      report,
      { slot, trial, seq: 2, reasons, fit: slot === 'a' ? 'new_a' : 'new_b', fitRequired: true },
      { seq: 0, fits: { old_a: null, new_a: fit, new_b: fit }, boots: run.starts.filter((boot) => boot !== again), mac: null, pair: { a: a.id, b: b.id } },
    )
  } catch (error) {
    wrongState(error)
  }
  if (report.mac !== macHash(own, macOf(run))) throw new Stop('E_ADDRESS', 'OpenDot runs, but Home Assistant will not find it.')
}

const conclude = (run: Run, started: boolean, reserve: Reserve): void =>
  run.view.show({ result: { started, reserve, name: hostName(macOf(run)) } })

export const cycle4 = (run: Run): Promise<void> => plainStart(run, 'start')

const awaitFirst = async (run: Run): Promise<Heard | null> => {
  const { clock } = run.outside
  const end = clock.now() + REPORT_LIMIT
  while (clock.now() < end) {
    const heard = await hear(run, end)
    if (heard) return heard
    await run.sleep(POLL)
  }
  return null
}

export const firstReport = async (run: Run): Promise<'trial' | 'done'> => {
  run.view.work('starting')
  let heard = await awaitFirst(run)
  if (!heard) {
    await plainStart(run, 'again')
    heard = await awaitFirst(run)
  }
  if (!heard) {
    conclude(run, false, 'waiting')
    return 'done'
  }
  await judge(run, heard, FIRST)
  run.starts.push(heard.report.boot)
  return 'trial'
}

const nextReport = async (run: Run, old: string, limit: number, still: Wanted): Promise<{ heard: Heard | null; fresh: boolean }> => {
  const { clock } = run.outside
  const end = clock.now() + limit
  let unchanged: Heard | null = null
  while (clock.now() < end) {
    const heard = await hear(run, end)
    if (heard && heard.report.boot !== old) return { heard, fresh: true }
    if (heard) {
      await judge(run, heard, still, old)
      unchanged = heard
    }
    await run.sleep(POLL)
  }
  return { heard: unchanged, fresh: false }
}

export const trial = async (run: Run): Promise<void> => {
  const { clock } = run.outside
  const before = run.starts.at(-1) as string
  conclude(run, true, 'waiting')
  run.view.show({ screen: 'done', work: null, plug: null })
  await ask(run, `[ "$(cat /proc/sys/kernel/random/boot_id)" = "${before}" ] && /usr/sbin/opendot-ota-restart try-a`, clock.now() + REPORT_LIMIT)
  const { heard, fresh } = await nextReport(run, before, REPORT_LIMIT, FIRST)
  if (!heard) throw unconfirmed()
  if (!fresh || heard.report.slot === 'b') {
    await judge(run, heard, BACK, fresh ? undefined : before)
    return conclude(run, true, 'unknown')
  }
  await judge(run, heard, TRIAL)
  run.starts.push(heard.report.boot)
  const back = await nextReport(run, heard.report.boot, RETURN_LIMIT, TRIAL)
  if (!back.heard || !back.fresh) throw unconfirmed()
  await judge(run, back.heard, BACK)
  conclude(run, true, 'checked')
}

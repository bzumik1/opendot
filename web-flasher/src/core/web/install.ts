import type { WorkPart } from '../backend'
import { send } from '../bl2usb'
import { utf8, text, type Bytes } from '../bytes'
import { Unsupported } from '../gate'
import type { Outcome } from '../od1'
import { FIT, SYSTEM } from '../package'
import type { RecordSpec } from '../plan'
import { buildId, planRecord, recordImage } from '../record'
import { Stop } from '../stop'
import { bytesSource, type Digest, type Source } from '../store'
import type { Run } from './run'
import { greetLoader, sendLoader, start } from './start'

const SAYS = 'opendot-flash: '
const RETURN_LIMIT = 60000
const OPEN_LIMIT = 3000
const TRIAL_RECORD = 2

const ACCESS = [
  ['wpa_supplicant.conf', 'wpa_supplicant.conf'],
  ['authorized_keys', 'authorized_keys'],
  ['dropbear_ed25519_host_key', 'dropbear/dropbear_ed25519_host_key'],
  ['wlan-mac', 'wlan-mac'],
] as const

const RECORDS: Record<1 | 2, RecordSpec> = {
  1: { offset: 1, active: 'b', a: null, b: 'new' },
  2: { offset: 2, active: 'b', a: 'new', b: 'new' },
}

type Volume = 'system_a' | 'system_b' | 'boot_a' | 'boot_b'

const hidden = (line: string): string =>
  line.replace(/\b(unit|fingerprint is|idme_nand \d+ bytes) [0-9a-f]{64}/g, '$1 (not shown)').replace(SAYS, '')

const passed = ({ code, lines }: Outcome, wanted: string[]): void => {
  if (code === 0 && wanted.every((line) => lines.includes(`${SAYS}${line}`))) return
  const reason = lines.findLast((line) => /REFUSED|FAILED/.test(line)) ?? lines.at(-1) ?? 'no answer'
  throw new Stop(code === null ? 'E_NOJOB' : 'E_FLASH', hidden(reason))
}

const proof = (volume: string, bytes: number, sum: string): string => `VERIFIED ${volume} ${bytes} bytes ${sum}, upd_marker 0, corrupted 0`

const write = async (run: Run, part: WorkPart, wanted: string[], work: (onLine: () => void) => Promise<Outcome>): Promise<void> => {
  run.written = true
  run.view.writing = true
  run.view.work(part)
  passed(await work(() => run.view.work(part)), wanted)
  run.view.writing = false
  run.view.work(part)
}

const attach = async (run: Run): Promise<void> => {
  run.view.work('preparing')
  run.view.show({ untouched: false })
  await run.get('session').echo.attach(run.get('accepted'), () => run.view.work('preparing'))
}

export const read = async (run: Run): Promise<void> => {
  const { signed, open } = run.get('files')
  const access = run.get('access')
  const session = run.get('session')
  let drawn = false
  const draw = async () => {
    drawn = true
    return access
  }
  run.view.work('reading')
  const taken = await session.read({ signed, open, draw, progress: (done, total) => run.view.work('reading', done, total) })
  run.held.taken = drawn ? taken : await session.reseal(access)
}

export const copy = async (run: Run): Promise<void> => {
  run.view.work('reading-again')
  run.held.copied = await run.get('session').check(run.get('taken'), (done, total) => run.view.work('reading-again', done, total))
}

export const recognise = async (run: Run): Promise<void> => {
  run.view.work('identify')
  run.held.recognised = await run.get('session').recognise(run.get('copied'))
}

export const accept = async (run: Run): Promise<void> => {
  const session = run.get('session')
  const accepted = run.get('accepted')
  await attach(run)
  run.view.work('way-back')
  const loaders = await session.loaders(accepted)
  await run.upload('factory/uboot_a.bin', bytesSource(loaders.uboot_a))
  await run.upload('factory/uboot_b.bin', bytesSource(loaders.uboot_b))
  const upload = (list: Bytes): Promise<string> => run.upload('factory/sums', bytesSource(list))
  await session.acceptWayBack(accepted, upload, () => run.view.work('way-back'))
}

export const cycle2 = (run: Run): Promise<void> => start(run, 'backed-up', true)

export const open = attach

export const verifyFactory = async (run: Run): Promise<void> => {
  run.view.work('verify')
  run.held.permit = await run.get('session').permit(run.get('accepted'))
}

const uploadAccess = async (run: Run): Promise<string> => {
  const od = run.get('od')
  const access = run.get('access')
  await od.remove('access')
  for (const [name] of ACCESS) await run.upload(`access/${name}`, bytesSource(access[`access/${name}`]))
  return od.path('access')
}

const otherAddress = (file: Bytes): Bytes =>
  utf8(text(file).replace(/[0-9a-f](?=[^0-9a-f]*$)/i, (digit) => (digit === '0' ? '1' : '0')))

const factoryUserdata = async (run: Run): Promise<void> => {
  const folder = await uploadAccess(run)
  await run.upload('access/wlan-mac', bytesSource(otherAddress(run.get('access')['access/wlan-mac'])))
  try {
    await run.get('session').echo.untouched(run.get('permit'), folder, () => run.view.work('preparing'))
  } catch (error) {
    throw error instanceof Stop && error.code === 'E_FLASHSTATE' ? new Unsupported(['userdata']) : error
  }
}

export const access = async (run: Run): Promise<void> => {
  run.view.work('preparing')
  await factoryUserdata(run)
  const folder = await uploadAccess(run)
  const wanted = [...ACCESS.map(([, path]) => `VERIFIED userdata/techo5-linux/${path}`), 'VERIFIED the rest of userdata unchanged']
  await write(run, 'settings', wanted, (onLine) => run.get('session').echo.access(run.get('permit'), folder, onLine))
}

export const provision = async (run: Run): Promise<void> => {
  const od = run.get('od')
  run.view.work('settings')
  await od.remove('stage')
  await od.remove('backup.tar')
  await run.upload('stage/api.key', bytesSource(run.get('access')['stage/api.key']))
  const wanted = ['VERIFIED userdata/opendot/api.key', 'VERIFIED techo5-linux unchanged']
  await write(run, 'settings', wanted, (onLine) =>
    run.get('session').echo.provision(run.get('permit'), od.path('stage'), od.path('backup.tar'), onLine))
  await od.remove('stage')
  await od.remove('backup.tar')
}

export const baseline = async (run: Run): Promise<void> => {
  const od = run.get('od')
  const onLine = (): void => run.view.work('settings')
  onLine()
  await od.remove('first.tar')
  passed(await run.get('session').echo.baseline(run.get('permit'), od.path('first.tar'), onLine), [])
  const found = await od.stat('first.tar')
  if (!found) throw new Stop('E_FILE', 'The first backup of the settings is missing.')
  await od.get('first.tar', found.size, found.sha256)
  await od.remove('first.tar')
}

const writeVolume = async (run: Run, volume: string, part: WorkPart, source: Source, digest: Digest): Promise<void> => {
  const file = await run.upload('image', source, (done) => run.view.work(part, done, 2 * source.size))
  await write(run, part, [proof(volume, digest.bytes, digest.sha256)], (onLine) =>
    run.get('session').echo.write(run.get('permit'), volume, file, digest, onLine))
  await run.get('od').remove('image')
}

export const writeImage = (volume: Volume) => async (run: Run): Promise<void> => {
  run.view.work('system')
  const { source, digest } = await run.image(volume.startsWith('system') ? SYSTEM : FIT, volume)
  await writeVolume(run, volume, 'system', source, digest)
}

export const writeRecord = (seq: 1 | 2) => async (run: Run): Promise<void> => {
  run.view.work('boot-files')
  const build = buildId(await run.role(SYSTEM))
  const source = bytesSource(recordImage(planRecord(RECORDS[seq], 0, { oldA: '', oldB: '', newA: build, newB: build })))
  await writeVolume(run, 'cache', 'boot-files', source, await run.digest(source, 'cache'))
}

export const proceed = async (run: Run): Promise<void> => {
  run.view.work('verify')
  run.held.permit = await run.get('session').proceed(run.get('accepted'))
}

const detach = async (run: Run): Promise<void> => {
  run.view.work('closing')
  await run.get('session').echo.detach(() => run.view.work('closing'))
}

const gone = (): Stop => new Stop('E_BL2', 'The Echo did not come back after the restart.')

const restartItself = async (run: Run): Promise<void> => {
  const { cable: { factory }, clock } = run.outside
  run.view.work('loader')
  let stopArrivals = (): void => {}
  const arrival = new Promise<unknown>((resolve) => {
    stopArrivals = factory.arrivals(resolve)
  })
  try {
    void run.get('od').reboot().catch(() => {})
    const handle = await run.until(arrival, RETURN_LIMIT, gone)
    run.unlink()
    const opening = factory.open(handle)
    const port = await run.until(opening, OPEN_LIMIT, gone).catch(() => {
      void opening.then((late) => late.close()).catch(() => {})
      throw gone()
    })
    try {
      await send(port, run.get('files').image, () => {}, clock)
    } catch {
      throw gone()
    } finally {
      void port.close()
    }
  } finally {
    stopArrivals()
  }
}

export const restartToLoader = async (run: Run): Promise<void> => {
  await detach(run)
  if (run.outside.cable.factory.permission() === 'lasting') await restartItself(run)
  else await sendLoader(run, 'checked', true)
  await greetLoader(run)
}

export const dryRun = async (run: Run): Promise<void> => {
  run.view.work('dry-run')
  await run.until(run.get('loader').trial(TRIAL_RECORD))
}

export const cycle3 = (run: Run): Promise<void> => start(run, 'checked', true)

const loaderFiles = async (run: Run) => {
  const load = async (role: 'uboot_a' | 'uboot_b') => {
    const { source, digest } = await run.image(role, role)
    return { file: await run.upload(`${role}.fit`, source), sum: digest.sha256, bytes: digest.bytes }
  }
  const [a, b] = [await load('uboot_a'), await load('uboot_b')]
  return { a, b, pair: `VERIFIED PAIR uboot_a ${a.sum} uboot_b ${b.sum}, one build for both slots` }
}

export const writePair = async (run: Run): Promise<void> => {
  run.view.work('boot-files')
  const { a, b, pair } = await loaderFiles(run)
  await write(run, 'boot-files', [pair, proof('uboot_a', a.bytes, a.sum), proof('uboot_b', b.bytes, b.sum)], (onLine) =>
    run.get('session').echo.writePair(run.get('permit'), a, b, onLine))
}

export const verifyPair = async (run: Run): Promise<void> => {
  run.view.work('boot-files')
  const { a, b, pair } = await loaderFiles(run)
  passed(await run.get('session').echo.verifyPair(a, b, () => run.view.work('boot-files')), [pair])
}

export const close = async (run: Run): Promise<void> => {
  await run.get('session').finished(run.get('accepted'))
  await detach(run)
}

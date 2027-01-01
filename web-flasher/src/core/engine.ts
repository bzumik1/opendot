import { ed25519 } from '@noble/curves/ed25519.js'
import { clean, hex, random, sha, text, utf8, type Bytes } from './bytes'
import type { Action, Backend, Busy, Host, Snapshot, StepInput } from './backend'
import { eccOffsets, partPath, readManifest, runBackup, ubiSource, verifyBackup } from './backup'
import { firstCopy, type First } from './bl2'
import { Fastboot } from './fastboot'
import { fdtSize } from './fdt'
import { newJournal, readJournal, writeJournal, type FileEntry, type Journal, type KeyMode, type Manifest } from './journal'
import {
  apiKeyFile, checkEnrolment, checkHexKey, checkName, checkSettings, macHash, noiseKey, normalMac, pkcs8, publicHex, readApiKey, sshPrivate, sshPublic,
} from './keys'
import { Od1, type Hello, type Outcome, type Tuning } from './od1'
import {
  PACKAGE_FILES, FIT, SYSTEM, UBOOTS, bootFits, checkApproved, checkUboot, checkVersion, openApproved, parseSums,
} from './package'
import { capacity, expectedAt, handlesUboot, LEFT, plan, stepAt, stepIndex, writesOf, type Slot, type Step } from './plan'
import { planRecord, readRecord, recordImage, type SlotRecord } from './record'
import { COPY_B, judgeReport, parseReport, type Report } from './report'
import { OPTIONAL, PUBLIC, sized } from './roles'
import { LinkLost, Stop } from './stop'
import { copyFile, digestSource, load, save, type Source, type Store } from './store'
import { checkUbi, chooseUbi, compareIdme, contested, imageLength, pebOf, RAW_PEB, readVolume, scanUbi, type RawSource, type UbiMap, UNNAMED } from './ubi'
import { inspectPair, inspectSingle } from './uboot'

const DEVICE_KINDS = ['attach', 'presave', 'provision', 'write', 'write-pair', 'verify-pair', 'leave']
const LOG_LINES = 300
const OTA = ['approver.pub', 'control.pub', 'controller.pub', 'device.seed', 'install.pub']
const SETTINGS = 'keys/stage/satellite.args'
const OTHER_ECHO = 'This is not the Echo of this session. This tool changed none of its volumes.'
const BEGINS_WITH_B = 'The first start program of this Echo (BL2) is set to begin with copy B of U-Boot. The installation has to see copy A start, so it cannot be done safely on this Echo. Nothing was written.'
const NOT_KEPT = 'This could not be saved in the session folder. Do not close the program: make the folder writable or free some space, then use the way back.'
const FIRST = 'presave/first.tar'
const DIFFERS = 'opendot-flash: REFUSED: userdata holds no first backup, and userdata/opendot differs from '
const NO_FIRST_BACKUP = 'opendot-flash: REFUSED: userdata holds no first backup, provision has changed nothing'
const backupStep = stepIndex('backup')
const packageStep = stepIndex('package')
const keysStep = stepIndex('keys')
const presaveStep = stepIndex('presave')

const bare = (value: string): string => value.replace(/^[ \t\r\n]+|[ \t\r\n]+$/g, '')

const hide = (line: string): string => line.replace(/\b(unit|fingerprint is|idme_nand \d+ bytes) [0-9a-f]{64}/g, '$1 (not shown)')

const certain = async (source: RawSource, map: UbiMap, ecc: number[]): Promise<void> => {
  const volumes = await contested(source, map, plan.writable, ecc)
  if (volumes.length === 0) return
  const names = volumes.join(', ')
  if (volumes.includes(UNNAMED)) {
    throw new Stop('E_UNCERTAIN', `The backup is not certain (${names}): the flash holds data, and nothing shows to which volume it belongs. Nothing is written. A new backup or a normal start of the Echo will probably not solve this.`)
  }
  throw new Stop('E_UNCERTAIN', `It is not certain what ${names} holds: the backup has a damaged or doubled block there. Nothing is written. Letting the Echo start normally once may help. Then begin again in a new session folder.`)
}

export const helperLines = (tool: Uint8Array): string[] => {
  const file = '/tmp/opendot-reboot-arg'
  const lines = [`: > ${file}; chmod 700 ${file}`]
  for (let at = 0; at < tool.length; at += 200) {
    const body = [...tool.subarray(at, at + 200)].map((byte) => `\\${byte.toString(8).padStart(3, '0')}`).join('')
    lines.push(`printf '${body}' >> ${file}`)
  }
  lines.push(`[ "$(sha256sum < ${file} | cut -c1-64)" = ${sha(tool)} ] && echo HELPER OK || echo HELPER DAMAGED`)
  lines.push(`sync; [ "$(sha256sum < ${file} | cut -c1-64)" = ${sha(tool)} ] && ${file} try-b`)
  return lines
}

export class Engine implements Backend {
  private readonly host: Host
  private readonly tuning: Partial<Tuning>
  private readonly journal: Journal
  private saved: Journal
  private readonly listeners = new Set<() => void>()
  private link: { kind: 'none' } | { kind: 'fastboot'; device: Fastboot } | { kind: 'serial'; device: Od1 } = { kind: 'none' }
  private busy: Busy | null = null
  private error: Snapshot['error'] = null
  private log: string[] = []
  private kitChecked = false
  private judged = false
  private stamped: Snapshot['stamped'] = null
  private barKept = true
  private mirrored = false
  private openBoot: string | null = null
  private unit: string | null = null
  private present = { flasher: false, versions: [] as string[], approved: false, uboots: [] as string[], keyFiles: [] as string[], helper: [] as string[] }
  private current: Snapshot

  private constructor(host: Host, journal: Journal, tuning: Partial<Tuning>) {
    this.host = host
    this.journal = journal
    this.saved = structuredClone(journal)
    this.tuning = tuning
    this.current = this.build()
  }

  static async open(host: Host, tuning: Partial<Tuning> = {}): Promise<Engine> {
    const found = await readJournal(host.store)
    const engine = new Engine(host, found ?? newJournal(), tuning)
    if (!found) {
      if (await host.store.open('backup/manifest.json')) {
        throw new Stop('E_SESSION', 'This folder holds a backup but no session.json. Choose the journal too, or use a new folder.')
      }
      await engine.persist()
    }
    if (host.second) await engine.follow()
    await engine.refresh()
    engine.changed()
    return engine
  }

  snapshot(): Snapshot {
    return this.current
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  private get step(): Step {
    return stepAt(this.journal.position, this.halves !== null)
  }

  private get halves(): NonNullable<Journal['package']>['pair'] {
    return this.journal.package?.pair ?? null
  }

  private get at(): string {
    const { mode, rollback } = this.journal
    return mode === 'forward' ? `forward/${this.step.id}` : `rollback/${rollback}`
  }

  private build(): Snapshot {
    const { journal } = this
    return {
      version: 1,
      host: this.host.kind,
      folder: clean(this.host.store.label),
      second: this.host.second ? clean(this.host.second.label) : null,
      nonce: journal.nonce,
      at: this.at,
      mode: journal.mode,
      position: journal.position,
      rollback: journal.rollback,
      started: journal.started,
      canRollback: journal.attached && journal.mode === 'forward',
      canGoBack: journal.mode === 'forward' && !journal.attached && journal.position > packageStep,
      link: this.link.kind,
      busy: this.busy,
      error: this.error,
      log: [...this.log],
      verified: [...journal.verified],
      seq: journal.seq,
      flasher: this.present.flasher,
      versions: this.present.versions,
      approved: this.present.approved,
      uboots: this.present.uboots,
      pair: this.halves !== null,
      releases: journal.package ? { a: journal.package.a.version, b: journal.package.b.version } : null,
      keys: journal.keys ? { mode: journal.keys.mode, devicePub: journal.keys.devicePub } : null,
      keyFiles: this.present.keyFiles,
      helper: this.present.helper,
      unconfirmed: this.host.unconfirmed(),
      mirror: journal.copy !== 'done' || journal.mode === 'rollback' ? 'none' : this.mirrored ? 'kept' : 'lost',
      kept: this.host.kept?.() ?? true,
      first: journal.first,
      barred: journal.barred,
      stamped: this.stamped,
      seen: null,
      demo: null,
    }
  }

  private changed(): void {
    this.current = this.build()
    for (const listener of this.listeners) listener()
  }

  private note(line: string): void {
    this.log.push(clean(hide(line), 300))
    if (this.log.length > LOG_LINES) this.log.splice(0, this.log.length - LOG_LINES)
  }

  private working(label: string, done = 0, total = 0, danger = false): void {
    this.busy = { label, done, total, danger }
    this.changed()
  }

  private async persist(): Promise<void> {
    this.journal.revision++
    try {
      await writeJournal(this.host.store, this.journal)
    } catch (error) {
      Object.assign(this.journal, structuredClone(this.saved))
      throw error
    }
    this.saved = structuredClone(this.journal)
    await this.twice((second) => writeJournal(second, this.journal))
  }

  private async twice(work: (second: Store) => Promise<void>): Promise<void> {
    const { second } = this.host
    if (!second || !this.mirrored || this.journal.copy !== 'done') return
    try {
      await work(second)
    } catch {
      this.mirrored = false
      this.note('The second folder could not be updated. Its backup stays as it was')
    }
  }

  private async ownFolder(second: Store): Promise<void> {
    const { journal } = this
    const other = 'The second folder belongs to another session. Nothing was changed in it. Choose another folder.'
    const theirs = await readJournal(second)
    if (theirs && theirs.nonce !== journal.nonce) throw new Stop('E_COPY', other)
    if (theirs && theirs.revision > journal.revision) {
      throw new Stop('E_COPY', 'The second folder is further on than this session. Open that folder as the session instead.')
    }
    const [mine, copied] = [await readManifest(this.host.store), await readManifest(second)]
    const list = (manifest: Manifest | null): string => JSON.stringify(manifest?.parts.map(({ mtd, index, sha256 }) => [mtd, index, sha256]) ?? null)
    if (journal.copy === 'done' ? !theirs || list(mine) !== list(copied) : !theirs && copied && list(mine) !== list(copied)) {
      throw new Stop('E_COPY', 'The second folder does not hold the backup of this session. Nothing was changed in it. Choose the right folder.')
    }
  }

  private copied(manifest: Manifest): { path: string; bytes: number; sha256: string }[] {
    return [
      ...manifest.parts.map((part) => ({ path: partPath(part), bytes: part.bytes, sha256: part.sha256 })),
      ...Object.entries(this.journal.files)
        .filter(([path]) => path.startsWith('old/') || path.startsWith('records/back-'))
        .map(([path, { bytes, sha256 }]) => ({ path, bytes, sha256 })),
    ]
  }

  private async mend(second: Store): Promise<void> {
    const { store } = this.host
    const manifest = await readManifest(store)
    if (!manifest) throw new Stop('E_COPY', 'The backup list of this session is missing.')
    const files = this.copied(manifest)
    let again = 0
    for (const [i, { path, bytes, sha256 }] of files.entries()) {
      if (this.busy) this.working('Checking the second folder', i, files.length)
      if ((await second.open(path))?.size === bytes) continue
      const source = await store.open(path)
      if (source && (await digestSource(source)).sha256 === sha256) await copyFile(store, second, path)
      const copy = await second.open(path)
      if (!copy || (await digestSource(copy)).sha256 !== sha256) {
        throw new Stop('E_COPY', `The second folder has no whole ${path}, and it could not be copied again. Choose another folder, or type ONE COPY to go on without it.`)
      }
      again++
    }
    const sums = 'backup/SHA256SUMS'
    if ((await second.open(sums))?.size !== (await store.open(sums))?.size) await copyFile(store, second, sums)
    if (again > 0) this.note(`${again} files were missing or cut off in the second folder and were copied again`)
  }

  private async sync(second: Store): Promise<void> {
    const { store } = this.host
    await this.ownFolder(second)
    try {
      await this.mend(second)
      for (const path of [...UBOOTS.map((role) => `package/${role}`), 'presave/opendot.tar', FIRST]) {
        if (await store.open(path)) await copyFile(store, second, path)
      }
      await writeJournal(second, this.journal)
    } catch (error) {
      throw error instanceof Stop && error.code === 'E_COPY' ? error : new Stop('E_COPY', 'The second folder could not be written.')
    }
    this.mirrored = true
  }

  private async follow(): Promise<void> {
    const { second } = this.host
    if (!second || this.mirrored || this.journal.copy !== 'done') return
    try {
      await this.sync(second)
    } catch (error) {
      this.note(error instanceof Stop ? error.message : 'The second folder could not be read.')
    }
  }

  private async paired(input: StepInput): Promise<void> {
    const { journal } = this
    if (journal.copy !== 'done' || journal.provision === 'done' || this.mirrored) return
    if (input.phrase === 'ONE COPY') {
      journal.copy = 'declined'
      await this.persist()
      return
    }
    const { second, kind } = this.host
    if (second) return this.sync(second)
    throw new Stop('E_COPY', kind === 'companion'
      ? 'The second folder of this session is not open. Start the program again with --copy-to and that folder, or type ONE COPY to go on without it.'
      : 'The second folder of this session is not open. Choose it again, or type ONE COPY to go on without it.')
  }

  private async decline(phrase: string): Promise<void> {
    const { journal } = this
    if (journal.mode !== 'forward' || journal.copy !== 'done' || journal.provision === 'done') throw new Stop('E_STATE', 'There is no second copy to give up at this point.')
    if (phrase !== 'ONE COPY') throw new Stop('E_CONFIRM', 'Type ONE COPY to go on without the second copy.')
    journal.copy = 'declined'
    this.mirrored = false
    await this.persist()
  }

  async pair(): Promise<void> {
    const { second } = this.host
    this.mirrored = false
    if (!second) return
    await this.exclusive('Checking the second folder', () => (this.journal.copy === 'done' ? this.sync(second) : this.ownFolder(second)))
  }

  private sealed(): void {
    if (this.host.seal?.() ?? true) return
    throw new Stop('E_CONFIRM', 'The browser saves the session file now. Choose it again below, then repeat this step. Without it nobody can go back if this page is lost.')
  }

  private async refresh(): Promise<void> {
    const { store } = this.host
    const sums = await store.open('package/SHA256SUMS')
    let versions: string[] = []
    if (sums) {
      let listed: string[] = []
      try {
        listed = [...parseSums(text(await load(store, 'package/SHA256SUMS', 1048576))).keys()]
      } catch (error) {
        if (!(error instanceof Stop) || error.code !== 'E_PACKAGE') throw error
      }
      const whole = await Promise.all(
        listed.map(async (version) =>
          (await Promise.all(PACKAGE_FILES.map((file) => store.open(`package/${version}/${file}`)))).every((file) => file !== null),
        ),
      )
      versions = listed.filter((_, i) => whole[i])
    }
    const uboots: string[] = []
    for (const role of UBOOTS) if (await store.open(`package/${role}`)) uboots.push(role)
    const keyFiles: string[] = []
    for (const name of PUBLIC) if (await store.open(`keys/public/${name}`)) keyFiles.push(name)
    for (const name of Object.keys(OPTIONAL)) if (await store.open(`keys/stage/${name}`)) keyFiles.push(name)
    const tool = (await store.open('helper/reboot_arg')) && (await load(store, 'helper/reboot_arg', 65536))
    this.present = {
      flasher: (await store.open('flasher.itb')) !== null,
      versions,
      approved: (await store.open('package/approved')) !== null,
      uboots,
      keyFiles,
      helper: tool && plan.rebootTools.includes(sha(tool)) ? helperLines(tool) : [],
    }
  }

  private async exclusive<T>(label: string, work: () => Promise<T>): Promise<T> {
    if (this.busy) throw new Stop('E_BUSY', 'Another action is still running.')
    this.error = null
    this.working(label)
    try {
      return await work()
    } catch (error) {
      const stop = error instanceof Stop ? error : new Stop('E_UNEXPECTED', error instanceof Error ? error.message : String(error))
      if (stop instanceof LinkLost) await this.unlink()
      this.error = { code: stop.code, text: clean(stop.message, 600) }
      this.note(`${stop.code}: ${stop.message}`)
      throw stop
    } finally {
      this.busy = null
      this.changed()
    }
  }

  async act(action: Action): Promise<string | null> {
    return this.exclusive('Working', async () => {
      await this.keepBar()
      if ('at' in action && action.at !== this.at) throw new Stop('E_STATE', 'This page was out of date. Look at the present step and try again.')
      switch (action.type) {
        case 'link':
          await this.connect(action.link)
          return null
        case 'unlink':
          await this.unlink()
          return null
        case 'boot':
          await this.bootFlasher()
          return null
        case 'step':
          await this.runStep(action.input)
          return null
        case 'keys':
          await this.makeKeys(action.mode, action.phrase)
          return null
        case 'back':
          if (!this.current.canGoBack) throw new Stop('E_STATE', 'The release cannot be changed after the flash was opened.')
          this.journal.position = packageStep
          this.journal.started = false
          await this.persist()
          return null
        case 'rollback':
          await this.runRollback(action.input)
          return null
        case 'reveal':
          if (this.journal.provision !== 'done') throw new Stop('E_STATE', 'The key is not on the Echo yet.')
          return readApiKey(await load(this.host.store, 'keys/stage/api.key', 256)).key
        case 'decline':
          await this.decline(action.phrase)
          return null
        case 'demo':
          throw new Stop('E_STATE', 'Only the demo can do this. Start the program with --demo.')
        case 'simple':
        case 'language':
          throw new Stop('E_STATE', 'Only the OpenDot program can do this.')
      }
    })
  }

  async putFile(role: string, source: Source): Promise<void> {
    await this.exclusive('Reading a file', async () => {
      const target = sized(role, source.size)
      if (role !== 'flasher' && (this.journal.mode !== 'forward' || this.journal.position > keysStep)) {
        throw new Stop('E_STATE', 'Files cannot be changed any more at this point.')
      }
      if (role.startsWith('package/') && this.journal.position > packageStep) {
        throw new Stop('E_STATE', 'Go back to the release step to change the release.')
      }
      if (target.path === SETTINGS) checkSettings(await source.read(0, source.size))
      if (role === 'flasher' && !plan.flasherFits.includes((await digestSource(source)).sha256)) {
        throw new Stop('E_PACKAGE', 'This is not a flasher image that this version knows. The session keeps the image it has.')
      }
      const writer = await this.host.store.create(target.path)
      for (let at = 0; at < source.size; at += plan.limits.nandChunk) {
        await writer.write(await source.read(at, Math.min(plan.limits.nandChunk, source.size - at)))
        this.working('Reading a file', at, source.size)
      }
      await writer.close()
      await this.refresh()
    })
  }

  private async connect(kind: 'fastboot' | 'serial'): Promise<void> {
    await this.unlink()
    if (kind === 'fastboot') {
      const device = new Fastboot(await this.host.openUsb())
      try {
        const info = await device.gate()
        this.note(`U-Boot answers: ${info.product}, ${info.build}`)
      } catch (error) {
        await device.close().catch(() => {})
        throw error
      }
      this.link = { kind, device }
      return
    }
    const device = new Od1(await this.host.openSerial(), this.tuning)
    try {
      const hello = await device.start()
      this.note(`The flasher answers, ${Math.floor(hello.memory / 1024)} MB of memory are free`)
      this.link = { kind, device }
      if (hello.rolling !== null && this.journal.mode === 'forward') {
        const now = await this.settle(device)
        if (!this.journal.attached || !now.attached) throw new Stop('E_DEVICE', 'A rollback of another session is running on this Echo.')
        await this.sameUnit(now)
        this.journal.mode = 'rollback'
        this.journal.rollback = 'write'
        this.journal.started = true
        await this.persist()
      }
    } catch (error) {
      this.link = { kind: 'none' }
      await device.close().catch(() => {})
      throw error
    }
  }

  private async sameUnit(hello: Hello): Promise<void> {
    if (this.unit === hello.boot) return
    if (!(await this.holds('idme_nand', this.journal.volumes.idme_nand ?? ''))) {
      throw new Stop('E_DEVICE', OTHER_ECHO)
    }
    this.unit = hello.boot
  }

  private async sameFlash(od: Od1, manifest: Manifest): Promise<void> {
    const peb = this.journal.idmePeb as number
    const read = await od.nand(plan.device.ubiMtd, peb * plan.limits.peb, plan.limits.peb)
    const now = await od.get('chunk', read.size, read.sha256)
    await od.remove('chunk')
    if (compareIdme(await ubiSource(this.host.store, manifest).read(peb * RAW_PEB, RAW_PEB), now) === 'different') {
      throw new Stop('E_DEVICE', OTHER_ECHO)
    }
  }

  private async unlink(): Promise<void> {
    const { link } = this
    this.link = { kind: 'none' }
    this.openBoot = null
    this.unit = null
    if (link.kind !== 'none') await link.device.close().catch(() => {})
  }

  private serial(): Od1 {
    if (this.link.kind !== 'serial') throw new Stop('E_LINK', 'Connect to the flasher on the Echo first.')
    return this.link.device
  }

  private fastboot(): Fastboot {
    if (this.link.kind !== 'fastboot') throw new Stop('E_LINK', 'Connect to U-Boot on the Echo first.')
    return this.link.device
  }

  private async bootFlasher(): Promise<void> {
    const device = this.fastboot()
    const image = await this.host.store.open('flasher.itb')
    if (!image) throw new Stop('E_FILE', 'Choose the flasher image first.')
    await device.boot(image, (done) => this.working('Loading the flasher into the memory of the Echo', done, image.size))
    this.note('The flasher was loaded and started')
    await this.unlink()
  }

  private async advance(verified?: string): Promise<void> {
    if (verified) this.journal.verified.push(verified)
    this.note(`Done: ${this.step.title}`)
    this.journal.position = Math.min(this.journal.position + 1, plan.forward.length - 1)
    this.journal.started = false
    await this.persist()
    this.changed()
  }

  private async runStep(input: StepInput): Promise<void> {
    if (this.journal.mode !== 'forward') throw new Stop('E_STATE', 'The way back has begun, so the installation cannot go on.')
    if (this.journal.barred) throw this.refusal(COPY_B)
    for (;;) {
      const { step } = this
      this.working(step.title)
      switch (step.kind) {
        case 'confirm':
          if (step.confirm?.some((item) => !input.confirm?.includes(item))) {
            throw new Stop('E_CONFIRM', 'Every point of the list must be true before you go on.')
          }
          await this.advance()
          return
        case 'report':
          await this.report(step, input)
          return
        case 'backup':
          await this.backup()
          return
        case 'extract':
          await this.extract()
          return
        case 'copy':
          await this.copy(input)
          return
        case 'package':
          await this.choosePackage(input)
          return
        case 'keys':
          await this.finishKeys(input)
          return
        case 'dryrun':
          await this.dryRun()
          return
        case 'finish':
          return
        case 'attach':
          await this.openFlash(input)
          await this.advance('Flash content equal to the plan')
          break
        case 'presave':
          await this.presave(input)
          break
        case 'provision':
          if (!(await this.provision(input))) continue
          break
        case 'write':
          await this.write(step)
          break
        case 'write-pair':
        case 'verify-pair':
          await this.writePair(step.kind)
          break
        case 'leave':
          await this.leave(input)
          return
      }
      if (!DEVICE_KINDS.includes(this.step.kind) || handlesUboot(this.step)) return
    }
  }

  private async judge(step: Pick<Step, 'cold' | 'expect'>, input: StepInput): Promise<Report> {
    const { journal } = this
    if (step.cold && !input.cut) throw new Stop('E_CONFIRM', 'Confirm that the power was off for ten seconds.')
    const report = parseReport(input.report ?? '', journal.nonce)
    const fit = (name: string): string | null => journal.files[name]?.fit ?? null
    const pair = this.halves
    judgeReport(report, step.expect as NonNullable<Step['expect']>, {
      seq: journal.seq,
      fits: { old_a: fit('old/boot_a'), new_a: fit('new/boot_a'), new_b: fit('new/boot_b') },
      boots: journal.reports.map((entry) => entry.boot),
      mac: journal.reports[0]?.mac ?? null,
      pair: pair && { a: pair.a.id, b: pair.b.id },
    })
    return report
  }

  private async report(step: Step, input: StepInput): Promise<void> {
    const { boot, slot, seq, fit, mac, uboot } = await this.judge(step, input).catch(async (error: unknown) => {
      throw error instanceof Stop && error.code === 'E_COPY_B' ? await this.bar(error.message) : error
    })
    if (step.id === 'baseline' && uboot !== null) {
      this.stamped = 'reported'
      this.note('This Echo already starts with a stamped OpenDot U-Boot')
    }
    this.journal.reports.push({ step: step.id, boot, slot, seq, fit, mac })
    await this.advance(`Report accepted: ${step.title}`)
  }

  private async bar(text: string): Promise<Stop> {
    this.journal.barred = true
    this.saved.barred = true
    this.barKept = false
    await this.keepBar()
    return this.refusal(text)
  }

  private async keepBar(): Promise<void> {
    if (this.barKept) return
    try {
      await this.persist()
      this.barKept = true
    } catch (error) {
      this.note(`The refusal could not be saved: ${error instanceof Error ? error.message : String(error)}`)
    }
  }

  private refusal(text: string): Stop {
    return new Stop('E_COPY_B', this.barKept ? text : `${text} ${NOT_KEPT}`)
  }

  private async settle(od: Od1): Promise<Hello> {
    const outcome = await od.drain((line) => this.working(clean(hide(line).replace('opendot-flash: ', '')), 0, 0, true))
    if (outcome) for (const line of outcome.lines) this.note(line)
    return od.hello()
  }

  private async flash(args: string[], label: string, danger = true): Promise<Outcome> {
    this.working(label, 0, 0, danger)
    const outcome = await this.serial().flash(args, (line) => this.working(clean(hide(line).replace('opendot-flash: ', '')), 0, 0, danger))
    for (const line of outcome.lines) this.note(line)
    return outcome
  }

  private async must(args: string[], label: string, wanted: string[], danger = true): Promise<Outcome> {
    return this.passed(await this.flash(args, label, danger), wanted)
  }

  private passed(outcome: Outcome, wanted: string[]): Outcome {
    const missing = wanted.filter((line) => !outcome.lines.includes(`opendot-flash: ${line}`))
    if (outcome.code !== 0 || missing.length > 0) {
      const reason = outcome.lines.findLast((line) => /REFUSED|FAILED/.test(line)) ?? outcome.lines.at(-1) ?? 'no answer'
      throw new Stop(outcome.code === null ? 'E_NOJOB' : 'E_FLASH', hide(reason).replace('opendot-flash: ', ''))
    }
    return outcome
  }

  private async confirmUnit(label: string, danger: boolean): Promise<Outcome> {
    const unit = this.journal.volumes.idme_nand
    if (!unit) throw new Stop('E_STATE', 'The identity of the Echo was not read from the backup yet.')
    const outcome = await this.flash(['attach', unit], label, danger)
    if (outcome.lines.some((line) => line.includes('this is another unit'))) throw new Stop('E_DEVICE', OTHER_ECHO)
    return this.passed(outcome, ['MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard', `unit ${unit}`])
  }

  private async firstBackup(od: Od1): Promise<{ file: string; size: number; sha256: string } | null> {
    const file = `first-${hex(random(4))}.tar`
    const outcome = await this.flash(['baseline', od.path(file)], 'Looking for the first backup of the settings on the Echo', false)
    if (outcome.code === 1 && outcome.lines.includes(NO_FIRST_BACKUP)) return null
    this.passed(outcome, [])
    const read = await od.stat(file)
    if (!read || !outcome.lines.includes(`opendot-flash: first backup of userdata/opendot: SHA-256 ${read.sha256} ${od.path(file)}`)) {
      throw new Stop('E_FLASH', 'The first backup of the settings could not be read from the Echo.')
    }
    return { file, ...read }
  }

  private proof(volume: string, bytes: number, sum: string): string {
    return `VERIFIED ${volume} ${bytes} bytes ${sum}, upd_marker 0, corrupted 0`
  }

  private async holds(volume: string, sum: string): Promise<boolean> {
    const size = capacity(volume)
    const { code, lines } = await this.flash(['verify', volume, String(size), sum], `Checking ${volume}`, false)
    return code === 0 && lines.includes(`opendot-flash: ${this.proof(volume, size, sum)}`)
  }

  private file(path: string): FileEntry {
    const entry = this.journal.files[path]
    if (!entry) throw new Stop('E_FILE', `${path} is missing in this session.`)
    return entry
  }

  private async keep(path: string, stored: string, room: number, fit?: string): Promise<FileEntry> {
    const source = await this.host.store.open(stored)
    if (!source) throw new Stop('E_DISK', `${stored} could not be read back.`)
    const entry: FileEntry = { ...(await digestSource(source, room)), path: stored, ...(fit ? { fit } : {}) }
    this.journal.files[path] = entry
    return entry
  }

  private async backup(): Promise<void> {
    const od = this.serial()
    if (this.journal.attached) throw new Stop('E_STATE', 'The flash was already opened, so the backup stays as it is.')
    const hello = await od.hello()
    if (hello.job !== 'none' || hello.attached) throw new Stop('E_DEVICE', 'Another session has opened the flash of this Echo. Go on with the folder of that session. Restart the Echo only if no write was interrupted.')
    this.kitChecked = false
    this.judged = false
    const earlier = this.journal.idmePeb === null ? null : await readManifest(this.host.store)
    if (earlier) await this.sameFlash(od, earlier)
    await runBackup(
      od, this.host.store, hello.boot,
      (done, total) => this.working('Reading the whole flash', done, total),
      async () => {
        this.journal.volumes = {}
        this.journal.copy = null
        await this.persist()
      },
    )
    await this.advance('Backup complete, every part checked')
  }

  private async extract(): Promise<void> {
    const { journal } = this
    const { store } = this.host
    const manifest = await verifyBackup(store, (done, total) => this.working('Checking the backup on the disk', done, total))
    const source = ubiSource(store, manifest)
    const volumes: Record<string, string> = {}
    let first: First = 'unclear'
    try {
      const map = await chooseUbi(source)
      await certain(source, map, eccOffsets(manifest))
      await checkUbi(source, map, eccOffsets(manifest))
      const shapes = new Map<string, { head: Bytes; used: number }>()
      for (const [i, { name }] of plan.volumes.entries()) {
        this.working(`Reading ${name} from the backup`, i, plan.volumes.length)
        let head: Bytes | null = null
        const { sha256, used } = await readVolume(source, map, name, async (data) => {
          head ??= data.slice()
        })
        volumes[name] = sha256
        shapes.set(name, { head: head ?? new Uint8Array(0), used })
      }
      first = firstCopy(shapes.get('misc')?.head ?? new Uint8Array(0))
      for (const name of plan.writable) {
        const shape = shapes.get(name) as { head: Bytes; used: number }
        const length = imageLength(name, shape.head, shape.used)
        const path = `old/${name}`
        const writer = await store.create(path)
        let left = length
        await readVolume(source, map, name, async (data) => {
          if (left > 0) await writer.write(data.subarray(0, Math.min(left, data.length)))
          left -= data.length
        })
        await writer.close()
        const fit = name.startsWith('boot_') ? await this.fitDigest(path) : undefined
        const entry = await this.keep(path, path, capacity(name), fit)
        if (entry.bytes !== length || entry.full !== volumes[name]) throw new Error(`${name} has data where the kit expects none`)
      }
      journal.idmePeb = pebOf(map, 'idme_nand', 0) ?? null
    } catch (error) {
      if (error instanceof Stop) throw error
      throw new Stop('E_BASELINE', `This Echo cannot be brought back with this kit, so nothing is written: ${(error as Error).message}.`)
    }
    const refuse = (message: string): never => {
      throw new Stop('E_BASELINE', `${message} Nothing is written to an Echo that this kit cannot bring back.`)
    }
    if (journal.idmePeb === null) refuse('The identity volume is empty.')
    this.stamped = await this.presentPair()
    if (this.stamped) {
      const { label, sequence } = this.stamped
      throw new Stop('E_STAMPED', `Both U-Boot copies of this Echo already hold the stamped OpenDot build ${label}, sequence ${sequence}. This kit can only bring back the first U-Boot of a new unit, so it writes nothing here. The backup is complete and stays. Update this Echo over Wi-Fi.`)
    }
    for (const slot of ['a', 'b']) {
      if (!plan.knownUboot.includes(this.file(`old/uboot_${slot}`).sha256)) refuse(`uboot_${slot} is not a U-Boot that this kit knows.`)
      for (const name of [`uboot_${slot}`, `boot_${slot}`]) {
        if (!(await this.bringsBack(name))) refuse(`The flasher would not take ${name} from the backup back.`)
      }
    }
    if (first === 'b') {
      throw new Stop('E_BL2', BEGINS_WITH_B)
    }
    this.note(first === 'a'
      ? 'BL2 is set to begin with copy A of U-Boot'
      : 'The backup does not show for certain which copy of U-Boot BL2 begins with. The first cold start with the new U-Boot proves it')
    const found = readRecord(await load(store, 'old/cache'))
    if (!found) return refuse('The slot record is missing or its two copies differ.')
    const builds = { a: this.file('old/system_a').sha256.slice(0, 16), b: this.file('old/system_b').sha256.slice(0, 16) }
    if (found.active !== 'a') refuse('The Echo starts slot B, this kit begins with slot A.')
    if (found.buildA !== builds.a || (found.flags & 2 && found.buildB !== builds.b)) refuse('The slot record names other systems than the slots hold.')
    const baseline = journal.reports[0]
    if (baseline && baseline.seq !== found.seq) refuse('The report at the start came from another Echo, or the Echo was changed since.')
    if (baseline?.fit && baseline.fit !== this.file('old/boot_a').fit) refuse('The report at the start names another boot image.')
    journal.seq = found.seq
    journal.records['old/cache'] = found
    for (const slot of ['a', 'b']) await this.makeRecord(`back-${slot}`, { oldA: builds.a, oldB: builds.b, newA: '', newB: '' })
    const unchanged = journal.resume !== null
    journal.volumes = volumes
    journal.first = first
    this.kitChecked = false
    if (unchanged) {
      const resume = journal.resume as number
      journal.resume = null
      if (journal.copy !== null) journal.position = resume - 1
    }
    await this.advance('Way back prepared from the backup')
  }

  private async presentPair(): Promise<{ label: string; sequence: number } | null> {
    try {
      const { a } = inspectPair(await load(this.host.store, 'old/uboot_a'), await load(this.host.store, 'old/uboot_b'))
      return { label: a.label, sequence: a.sequence }
    } catch {
      return null
    }
  }

  private async bringsBack(name: string): Promise<boolean> {
    const image = await load(this.host.store, `old/${name}`)
    if (name.startsWith('boot_')) return bootFits(image)
    try {
      inspectSingle(image)
      return true
    } catch {
      return false
    }
  }

  private async fitDigest(path: string): Promise<string> {
    const image = await load(this.host.store, path)
    const size = fdtSize(image)
    if (size > image.length) throw new Stop('E_PACKAGE', 'A boot image is cut off.')
    return sha(image.subarray(0, size))
  }

  private async makeRecord(name: string, builds: { oldA: string; oldB: string; newA: string; newB: string }): Promise<void> {
    const spec = plan.records[name]
    if (!spec || this.journal.seq === null) throw new Stop('E_STATE', 'The slot record cannot be made yet.')
    const record: SlotRecord = planRecord(spec, this.journal.seq, builds)
    const path = `records/${name}`
    await save(this.host.store, path, recordImage(record))
    await this.keep(path, path, capacity('cache'))
    this.journal.records[path] = record
  }

  private async copy(input: StepInput): Promise<void> {
    const { store, second } = this.host
    if (input.phrase !== 'ONE COPY') {
      if (!second) throw new Stop('E_CONFIRM', 'Choose a second folder, or type ONE COPY to go on without one.')
      this.mirrored = false
      await this.ownFolder(second)
      const manifest = await verifyBackup(store)
      const paths = [
        'backup/manifest.json', 'backup/SHA256SUMS', ...this.copied(manifest).map(({ path }) => path),
      ]
      for (const [i, path] of paths.entries()) {
        this.working('Making the second copy', i, paths.length)
        await copyFile(store, second, path)
        const [a, b] = [await store.open(path), await second.open(path)]
        if (!a || !b || (await digestSource(a)).sha256 !== (await digestSource(b)).sha256) {
          throw new Stop('E_DISK', `The second copy of ${path} is not equal.`)
        }
      }
      await writeJournal(second, this.journal)
      this.journal.copy = 'done'
      this.mirrored = true
      await this.advance('Second copy checked')
      return
    }
    this.mirrored = false
    this.journal.copy = 'declined'
    await this.advance()
  }

  private async choosePackage(input: StepInput): Promise<void> {
    const { journal } = this
    const { store } = this.host
    const { versionA = '', versionB = '', ubootSha = '', ubootShaA = '', ubootShaB = '' } = input
    if (versionA === versionB) throw new Stop('E_PACKAGE', 'Slot A and slot B need two different builds.')
    if (!(await store.open('package/SHA256SUMS'))) throw new Stop('E_PACKAGE', 'Choose the folder of the release first.')
    const sums = parseSums(text(await load(store, 'package/SHA256SUMS', 1048576)))
    const check = (version: string, slot: Slot) =>
      checkVersion(store, version, sums, slot, (done) => this.working(`Checking ${version}`, done, 0))
    const a = await check(versionA, 'a')
    const b = await check(versionB, 'b')
    if (a.fit.sha256 === b.fit.sha256 || a.system.sha256 === b.system.sha256) {
      throw new Stop('E_PACKAGE', 'The two builds hold the same image, so a start could not prove which slot ran.')
    }
    const sum = (value: string): string => bare(value).toLowerCase()
    const uboot = await checkUboot(store, { single: sum(ubootSha), a: sum(ubootShaA), b: sum(ubootShaB) })
    journal.package = { a, b, ...uboot }
    for (const [slot, build] of [['a', a], ['b', b]] as const) {
      const boot = `package/${build.version}/${FIT}`
      await this.keep(`new/boot_${slot}`, boot, capacity(`boot_${slot}`), await this.fitDigest(boot))
      await this.keep(`new/system_${slot}`, `package/${build.version}/${SYSTEM}`, capacity(`system_${slot}`))
    }
    const roles = uboot.pair ? ['uboot_a', 'uboot_b'] : ['uboot']
    for (const role of UBOOTS) delete journal.files[`new/${role}`]
    for (const role of roles) await this.keep(`new/${role}`, `package/${role}`, capacity('uboot_a'))
    const old = journal.records['old/cache'] as SlotRecord
    const builds = {
      oldA: old.buildA,
      oldB: old.buildB,
      newA: this.file('new/system_a').sha256.slice(0, 16),
      newB: this.file('new/system_b').sha256.slice(0, 16),
    }
    for (const name of ['first', 'b-only', 'both']) await this.makeRecord(name, builds)
    await this.twice(async (second) => {
      for (const role of roles) await copyFile(store, second, `package/${role}`)
    })
    await this.advance('Release checked')
  }

  private async makeKeys(mode: KeyMode, phrase?: string): Promise<void> {
    const { journal } = this
    const { store } = this.host
    if (journal.position !== keysStep || journal.mode !== 'forward') throw new Stop('E_STATE', 'Keys are made at their own step.')
    if (mode === 'generate' && phrase !== 'NO CONTROLLER') throw new Stop('E_CONFIRM', 'Type NO CONTROLLER to make every key here.')
    let devicePub: string | null = null
    if (mode !== 'no-updates') {
      if (!(await store.open('keys/stage/ota/device.seed'))) await save(store, 'keys/stage/ota/device.seed', random(32))
      devicePub = publicHex(await load(store, 'keys/stage/ota/device.seed', 32))
    }
    if (mode === 'generate' && !(journal.keys?.mode === 'generate')) {
      const [approver, controller, install, control] = [random(32), random(32), random(32), random(32)]
      await save(store, 'keys/private/approver.pem', utf8(pkcs8(approver)))
      await save(store, 'keys/private/controller.seed', controller)
      await save(store, 'keys/private/install', utf8(sshPrivate(install)))
      await save(store, 'keys/private/control', utf8(sshPrivate(control)))
      await save(store, 'keys/public/approver.pub', utf8(`${publicHex(approver)}\n`))
      await save(store, 'keys/public/controller.pub', utf8(`${publicHex(controller)}\n`))
      await save(store, 'keys/public/install.pub', utf8(sshPublic(install)))
      await save(store, 'keys/public/control.pub', utf8(sshPublic(control)))
    }
    if (mode !== 'generate' && journal.keys?.mode === 'generate') {
      for (const name of PUBLIC) await store.remove(`keys/public/${name}`)
    }
    journal.keys = { mode, devicePub, stage: [] }
    await this.persist()
    await this.refresh()
  }

  private async finishKeys(input: StepInput): Promise<void> {
    const { journal } = this
    const { store } = this.host
    const { keys } = journal
    if (!keys) throw new Stop('E_KEYS', 'Choose first how the keys are made.')
    if (!journal.package) throw new Stop('E_STATE', 'Choose a release first.')
    const mac = normalMac(input.mac ?? '')
    if (macHash(journal.nonce, mac) !== journal.reports[0]?.mac) {
      throw new Stop('E_KEYS', 'This is not the Wi-Fi address of the Echo that gave the report at the start.')
    }
    const name = bare(input.name ?? '')
    if (name) {
      checkName(name)
      await save(store, 'keys/stage/name', utf8(`${name}\n`))
    } else {
      await store.remove('keys/stage/name')
    }
    let approver: string
    if (keys.mode === 'no-updates') {
      approver = checkHexKey(utf8(`${bare(input.approver ?? '')}\n`), 'The approver key')
    } else {
      const files = {} as Record<(typeof PUBLIC)[number], Bytes>
      for (const file of PUBLIC) {
        if (!(await store.open(`keys/public/${file}`))) throw new Stop('E_KEYS', `${file} is missing.`)
        files[file] = await load(store, `keys/public/${file}`, 256)
      }
      const seed = await load(store, 'keys/stage/ota/device.seed', 32)
      if (seed.length !== 32 || seed.every((byte) => byte === seed[0]) || hex(ed25519.getPublicKey(seed)) !== keys.devicePub) {
        throw new Stop('E_KEYS', 'The saved key of the Echo is damaged. Make the keys again.')
      }
      approver = checkEnrolment(files, keys.devicePub as string)
      for (const file of PUBLIC) await save(store, `keys/stage/ota/${file}`, files[file])
    }
    if (!(await store.open('package/approved'))) throw new Stop('E_PACKAGE', 'The signed list of approved builds is missing.')
    checkApproved(openApproved(await load(store, 'package/approved', 16384), approver), [journal.package.a, journal.package.b])
    const present = await store.open('keys/stage/api.key')
    const same = present !== null && readApiKey(await load(store, 'keys/stage/api.key', 256)).mac === mac
    if (!same) await save(store, 'keys/stage/api.key', apiKeyFile(mac, noiseKey()))
    keys.stage = []
    const names = ['api.key', 'ha-ca.pem', 'name', 'satellite.args', ...(keys.mode === 'no-updates' ? [] : OTA.map((file) => `ota/${file}`))]
    for (const file of names) {
      const source = await store.open(`keys/stage/${file}`)
      if (!source) continue
      if (file === 'satellite.args') checkSettings(await load(store, SETTINGS, 4096))
      const { bytes, sha256 } = await digestSource(source)
      keys.stage.push({ name: file, bytes, sha256 })
    }
    await this.advance('Keys ready')
  }

  private confirmed(prefixes: string[]): void {
    const open = this.host.unconfirmed().filter((path) => prefixes.some((prefix) => path.startsWith(prefix)))
    if (open.length > 0) {
      throw new Stop('E_CONFIRM', `Choose the ${open.length} downloaded files of this session again, so that they can be checked on the disk.`)
    }
  }

  private async checkKit(): Promise<Manifest> {
    const { presave, provision } = this.journal
    const settings = presave !== null && provision !== 'no'
    this.confirmed(['backup/', 'old/', 'records/', ...(settings ? ['presave/'] : [])])
    const { store } = this.host
    const manifest = await verifyBackup(store, (done, total) => this.working('Checking the backup on the disk', done, total))
    for (const path of [...plan.writable.map((name) => `old/${name}`), 'records/back-a', 'records/back-b']) {
      const entry = this.file(path)
      const source = await store.open(entry.path)
      if (!source || (await digestSource(source)).sha256 !== entry.sha256) {
        throw new Stop('E_BACKUP', `${path} is missing or damaged. Nothing is written without a whole way back.`)
      }
    }
    if (settings) {
      const source = await store.open('presave/opendot.tar')
      if (!source || (await digestSource(source)).sha256 !== presave.sha256) {
        throw new Stop('E_BACKUP', 'The saved settings of the Echo are missing or damaged. Nothing is written without a whole way back.')
      }
    }
    return manifest
  }

  private async acceptKit(manifest: Manifest): Promise<void> {
    await this.preference(manifest)
    this.kitChecked = true
  }

  private async preference(manifest: Manifest): Promise<void> {
    const { journal } = this
    if (journal.mode !== 'forward' || Object.keys(journal.volumes).length === 0) return
    if (journal.first === null) {
      const source = ubiSource(this.host.store, manifest)
      let head: Bytes | null = null
      await readVolume(source, await scanUbi(source, eccOffsets(manifest)), 'misc', async (data) => {
        head ??= data.slice()
      })
      journal.first = firstCopy(head ?? new Uint8Array(0))
      await this.persist()
    }
    if (journal.first !== 'b') return
    if (!journal.attached) throw new Stop('E_BL2', BEGINS_WITH_B)
    throw await this.bar('The backup shows that this Echo begins with copy B of U-Boot. An earlier version of this program did not look at that. The installation cannot go on from here. Use the way back.')
  }

  private async verdict(manifest: Manifest): Promise<void> {
    const source = ubiSource(this.host.store, manifest)
    await certain(source, await chooseUbi(source), eccOffsets(manifest))
  }

  private async doubt(manifest: Manifest): Promise<unknown> {
    try {
      await this.verdict(manifest)
      return null
    } catch (error) {
      return error
    }
  }

  private async closeUncertain(hello: Hello): Promise<boolean> {
    if (!hello.attached) return true
    try {
      await this.sameUnit(hello)
    } catch (error) {
      if (error instanceof LinkLost) throw error
      return false
    }
    await this.must(['detach'], 'Closing the flash', [])
    return true
  }

  private async setAside(error: unknown, hello: Hello | null): Promise<unknown> {
    if (!(error instanceof Stop && error.code === 'E_UNCERTAIN')) return error
    const closed = hello !== null && (await this.closeUncertain(hello))
    const { journal } = this
    journal.mode = 'forward'
    journal.rollback = null
    if (closed) {
      journal.attached = false
      journal.barred = false
    }
    await this.persist()
    return error
  }

  private nothingBegun(): boolean {
    const { started, verified } = this.journal
    return this.step.all === true && !started && !verified.some((line) => line.startsWith('Way back: '))
  }

  private async judgeWayBack(hello: Hello | null): Promise<void> {
    if (this.judged || (hello?.rolling ?? null) !== null || !this.nothingBegun()) return
    const error = await this.doubt(await this.checkKit())
    if (error !== null) throw await this.setAside(error, hello)
    this.judged = true
  }

  private async attach(od: Od1, hello: Hello, input: StepInput): Promise<Outcome> {
    const { journal } = this
    const { boot } = hello
    if (journal.attached) this.sealed()
    const manifest = await this.checkKit()
    const untouched = journal.mode === 'forward' && (!journal.attached || this.step.all === true)
    const error = untouched ? await this.doubt(manifest) : null
    if (error === null) await this.acceptKit(manifest)
    if (untouched) {
      const stale = manifest.parts.some((part) => part.boot !== boot)
      if (stale || Object.keys(journal.volumes).length === 0) {
        journal.attached = false
        journal.resume = journal.position
        journal.position = backupStep
        await this.persist()
        throw new Stop('E_AGAIN', 'The flasher was restarted since the backup, so the flash is compared with the backup once more. Your files stay.')
      }
    }
    if (error !== null) throw await this.setAside(error, hello)
    await this.sameFlash(od, manifest)
    if (!journal.attached) {
      journal.attached = true
      await this.persist()
    }
    if (untouched) await this.paired(input)
    this.sealed()
    const status = await this.confirmUnit('Opening the flash', true)
    try {
      await this.sameUnit(hello)
      return status
    } catch (error) {
      if (!(error instanceof LinkLost)) await this.must(['detach'], 'Closing the flash', [])
      throw error
    }
  }

  private async reopen(od: Od1, hello: Hello, input: StepInput): Promise<Outcome> {
    if (!hello.attached) return this.attach(od, hello, input)
    const untouched = this.journal.mode === 'forward' && this.step.all === true
    const manifest = untouched || !this.kitChecked ? await this.checkKit() : null
    const error = untouched && manifest ? await this.doubt(manifest) : null
    if (error !== null) throw await this.setAside(error, hello)
    await this.sameUnit(hello)
    if (manifest) await this.acceptKit(manifest)
    return this.confirmUnit('Checking the flash', false)
  }

  private async openFlash(input: StepInput): Promise<void> {
    const { journal, step } = this
    const od = this.serial()
    await this.paired(input)
    await this.follow()
    const hello = await this.settle(od)
    if (hello.rolling !== null) throw new Stop('E_STATE', 'A rollback is in progress on the Echo.')
    if (hello.attached && !journal.attached) throw new Stop('E_DEVICE', 'Another session has opened the flash of this Echo. Go on with the folder of that session. Restart the Echo only if no write was interrupted.')
    const status = await this.reopen(od, hello, input)
    const expected = expectedAt(journal.position, this.halves !== null)
    const torn = journal.started ? writesOf(step) : []
    const emptied = torn.filter((name) => name.startsWith('system_')).map((name) => name.replace('system_', 'boot_'))
    for (const { id, name } of plan.volumes) {
      if (torn.includes(name) || emptied.includes(name)) continue
      if (!status.lines.includes(`opendot-flash: volume ${id} ${name} upd_marker 0 corrupted 0`)) {
        throw new Stop('E_FLASHSTATE', `An update of ${name} was interrupted, which this step does not expect. Use the way back.`)
      }
    }
    const cache = status.lines.find((line) => line.startsWith('opendot-flash: cache: ')) ?? ''
    const known = expected.records.some((path) => {
      const record = journal.records[path]
      const bootable = record ? `${record.flags & 1 ? 'a' : ''}${record.flags & 2 ? 'b' : ''}` : ''
      return record !== undefined && cache.startsWith(`opendot-flash: cache: sequence ${record.seq}, active ${record.active}, bootable ${bootable}, `) &&
        cache.endsWith(` builds ${record.buildA} ${record.buildB}`)
    })
    if (!known && !(torn.includes('cache') && cache.includes('no valid record'))) {
      throw new Stop('E_FLASHSTATE', 'The slot record on the Echo is not the one of this step. Use the way back.')
    }
    const sums: Record<string, string> = step.all
      ? { ...journal.volumes }
      : Object.fromEntries(Object.entries(expected.volumes).map(([name, path]) => [name, this.file(path).full]))
    for (const [name, sum] of Object.entries(sums)) {
      if (!(await this.holds(name, sum))) {
        throw new Stop('E_FLASHSTATE', `${name} does not hold what this step expects. Use the way back.`)
      }
    }
    this.openBoot = hello.boot
  }

  private async ready(input: StepInput = {}): Promise<Od1> {
    const od = this.serial()
    const hello = await this.settle(od)
    if (!hello.attached || hello.boot !== this.openBoot) await this.openFlash(input)
    return od
  }

  private async presave(input: StepInput): Promise<void> {
    const { journal } = this
    const { store } = this.host
    await this.paired(input)
    const od = await this.ready(input)
    const tool = await od.helper()
    if (!plan.rebootTools.includes(sha(tool))) throw new Stop('E_TOOL', 'The flasher holds another restart helper than this program knows.')
    await save(store, 'helper/reboot_arg', tool)
    const known = journal.presave ?? (await store.open('presave/opendot.tar'))
    const read = await od.presave()
    if (read.mac === null) this.note('The flash names no Wi-Fi address, so only the identity data proved which Echo this is')
    if (read.mac !== null && macHash(journal.nonce, normalMac(read.mac)) !== journal.reports[0]?.mac) {
      throw new Stop('E_DEVICE', 'The Wi-Fi address on the flash is not the one of the report. No volume was changed.')
    }
    if (read.ota && journal.keys?.mode === 'no-updates') {
      throw new Stop('E_KEYS', 'This Echo already takes updates over Wi-Fi. Its keys would not fit any more. Go back to the old software, then start a new session and choose the way with update keys.')
    }
    const first = await this.firstBackup(od)
    if (first) this.note('An earlier installation wrote keys to this Echo and kept the settings from before it. Once new keys are written, the way back brings back those settings')
    if (!known || (journal.provision === 'no' && journal.presave)) {
      const { file, size, sha256 } = first ?? { file: 'presave.tar', ...read }
      const data = await od.get(file, size, sha256)
      await save(store, 'presave/opendot.tar', data)
    } else if (!journal.presave) {
      journal.provision = 'started'
    }
    await od.remove('presave.tar')
    if (first) await od.remove(first.file)
    const { sha256, bytes } = await this.keep('presave/opendot.tar', 'presave/opendot.tar', 0)
    await this.twice((second) => copyFile(store, second, 'presave/opendot.tar'))
    journal.presave = { bytes, sha256, boot: this.openBoot as string, ota: read.ota }
    await this.refresh()
    await this.advance('Present settings saved')
  }

  private async provision(input: StepInput): Promise<boolean> {
    const { journal } = this
    const { store } = this.host
    this.confirmed(['presave/', 'keys/', 'records/'])
    await this.paired(input)
    const od = await this.ready(input)
    if (journal.provision === 'no' && journal.presave?.boot !== this.openBoot) {
      journal.position = presaveStep
      await this.persist()
      return false
    }
    const stage = journal.keys?.stage ?? []
    if (!stage.some((file) => file.name === 'api.key')) throw new Stop('E_KEYS', 'The keys are not ready.')
    await od.remove('stage')
    for (const file of stage) {
      const source = await store.open(`keys/stage/${file.name}`)
      if (!source || (await od.put(`stage/${file.name}`, source)) !== file.sha256) {
        throw new Stop('E_KEYS', `${file.name} was changed since the key step.`)
      }
    }
    if (journal.provision !== 'started' || !journal.started) {
      journal.provision = 'started'
      journal.started = true
      await this.persist()
    }
    await this.paired(input)
    this.sealed()
    const tar = `saved-${hex(random(4))}.tar`
    const { lines } = await this.must(['provision', od.path('stage'), od.path(tar)], 'Writing the keys', [
      ...stage.map((file) => `VERIFIED userdata/opendot/${file.name}`),
      'VERIFIED techo5-linux unchanged',
    ])
    await od.remove('stage')
    await od.remove(tar)
    const kept = lines.map((line) => /first backup of userdata\/opendot.*: SHA-256 ([0-9a-f]{64}) /.exec(line)?.[1]).find((sum) => sum)
    if (kept !== journal.presave?.sha256) this.note('The Echo keeps another first backup of its settings than this session. The way back uses the one on the Echo')
    journal.provision = 'done'
    await this.advance('userdata/opendot VERIFIED, techo5-linux unchanged')
    return true
  }

  private async send(od: Od1, path: string, label: string, name = 'image'): Promise<{ file: string; sum: string; bytes: number }> {
    const entry = this.file(path)
    const source = await this.host.store.open(entry.path)
    if (!source) throw new Stop('E_FILE', `${path} is missing in the session folder.`)
    if (path.startsWith('old/uboot_')) inspectSingle(await this.whole(path))
    if ((await od.put(name, source, (done) => this.working(label, done, source.size))) !== entry.sha256) {
      await od.remove(name)
      throw new Stop('E_FILE', `${path} was changed on the disk. Nothing was written from it.`)
    }
    return { file: od.path(name), sum: entry.sha256, bytes: entry.bytes }
  }

  private async write(step: Step): Promise<void> {
    const { journal } = this
    const volume = step.volume as string
    const od = await this.ready()
    const entry = this.file(step.file as string)
    if (volume.startsWith('uboot_')) inspectSingle(await this.whole(step.file as string))
    const done = this.proof(volume, entry.bytes, entry.sha256)
    if (!(journal.started && (await this.holds(volume, entry.full)))) {
      if (volume.startsWith('uboot_')) await this.sameChoice()
      const { file } = await this.send(od, step.file as string, `Copying the file for ${volume} to the memory of the Echo`)
      journal.started = true
      await this.persist()
      await this.must(['write', volume, file, entry.sha256], `Writing ${volume}`, [done])
    }
    await od.remove('image')
    await this.advance(done)
  }

  private async sameChoice(): Promise<void> {
    const { started, volumes } = this.journal
    if (await this.holds('misc', volumes.misc ?? '')) return
    const now = started ? 'An earlier write of U-Boot may be cut off, so keep the power on.' : 'No U-Boot was written.'
    throw new Stop('E_FLASHSTATE', `misc, which tells BL2 the copy of U-Boot to begin with, is not the one of the backup any more. ${now} Use the way back.`)
  }

  private async whole(path: string): Promise<Bytes> {
    const entry = this.file(path)
    const data = await load(this.host.store, entry.path)
    if (sha(data) !== entry.sha256) throw new Stop('E_FILE', `${path} was changed on the disk. Nothing was written from it.`)
    return data
  }

  private async writePair(command: 'write-pair' | 'verify-pair'): Promise<void> {
    const { journal } = this
    const od = await this.ready()
    const paths = ['new/uboot_a', 'new/uboot_b'] as const
    const found = inspectPair(await this.whole(paths[0]), await this.whole(paths[1]))
    if (found.a.id !== this.halves?.a.id || found.b.id !== this.halves.b.id) throw new Stop('E_FILE', 'The U-Boot files are not the pair of this session.')
    const a = await this.send(od, paths[0], 'Copying U-Boot for copy A to the memory of the Echo', 'image-a')
    const b = await this.send(od, paths[1], 'Copying U-Boot for copy B to the memory of the Echo', 'image-b')
    const both = `VERIFIED PAIR uboot_a ${a.sum} uboot_b ${b.sum}, one build for both slots`
    const writing = command === 'write-pair'
    if (writing) {
      await this.sameChoice()
      journal.started = true
      await this.persist()
    }
    await this.must(
      [command, a.file, a.sum, b.file, b.sum],
      writing ? 'Writing uboot_a and uboot_b' : 'Checking uboot_a and uboot_b',
      writing ? [this.proof('uboot_a', a.bytes, a.sum), this.proof('uboot_b', b.bytes, b.sum), both] : [both],
      writing,
    )
    await od.remove('image-a')
    await od.remove('image-b')
    await this.advance(both)
  }

  private async leave(input: StepInput): Promise<void> {
    if (!input.off) await this.shutdown()
    else if (this.link.kind === 'serial') throw new Stop('E_STATE', 'The flasher is still connected, so the Echo is not off.')
    await this.advance()
  }

  private async shutdown(): Promise<void> {
    const od = this.serial()
    const hello = await this.settle(od)
    if (hello.attached) await this.sameUnit(hello)
    if (hello.attached) await this.must(['detach'], 'Closing the flash', ['ubi0 is detached; go on with block status for a bench check, or end the session with: reboot -f, then cut the power for 10 s'])
    await od.reboot()
    await this.unlink()
  }

  private async dryRun(): Promise<void> {
    const seq = this.journal.records['records/both']?.seq
    if (seq === undefined) throw new Stop('E_STATE', 'The slot record is missing.')
    const device = this.fastboot()
    try {
      this.note(await device.dryRun(seq))
    } finally {
      await this.unlink()
    }
    await this.advance('Dry run chose slot B')
  }

  private async runRollback(input: StepInput): Promise<void> {
    const { journal } = this
    if (journal.mode === 'forward') {
      if (!journal.attached) throw new Stop('E_STATE', 'Nothing was written yet, so there is nothing to bring back.')
      if (input.phrase !== 'GO BACK') throw new Stop('E_CONFIRM', 'Type GO BACK to bring the old software back.')
      if (this.nothingBegun()) await this.judgeWayBack(this.link.kind === 'serial' ? await this.settle(this.link.device) : null)
      journal.mode = 'rollback'
      journal.rollback = 'write'
      await this.persist()
      return
    }
    if (journal.rollback === 'write') {
      await this.rollbackWrites()
      journal.rollback = 'leave'
      journal.started = false
      await this.persist()
    }
    if (journal.rollback === 'leave') {
      if (!input.off) await this.shutdown()
      else if (this.link.kind === 'serial') throw new Stop('E_STATE', 'The flasher is still connected, so the Echo is not off.')
      journal.rollback = 'check'
      await this.persist()
      return
    }
    if (journal.rollback === 'check') {
      if (input.phrase === 'GO BACK') {
        journal.rollback = 'write'
        await this.persist()
        return
      }
      const { boot, slot, seq, fit, mac } = await this.judge(
        { cold: true, expect: { slot: 'a', trial: 0, seq: 0, reasons: ['normal'], fit: 'old_a', fitRequired: false } },
        input,
      )
      journal.reports.push({ step: 'rollback', boot, slot, seq, fit, mac })
      journal.rollback = 'done'
      await this.persist()
    }
  }

  private async rollbackWrites(): Promise<void> {
    const { journal } = this
    const od = this.serial()
    await this.follow()
    const hello = await this.settle(od)
    await this.judgeWayBack(hello)
    await this.reopen(od, hello, {})
    if (!journal.started) {
      journal.started = true
      await this.persist()
    }
    let next = hello.rolling
    if (next === null) {
      next = await this.beginRollback(od)
      journal.verified = journal.verified.filter((line) => !line.startsWith('Way back: '))
      await this.persist()
    }
    while (next !== null) {
      const step: string = next
      if (step === 'userdata' && journal.provision === 'no') {
        this.note('The keys were never written, so userdata stays as it is')
        return
      }
      const path = step === 'cache saved' ? 'old/cache'
        : step === 'userdata' ? (journal.files[FIRST] ? FIRST : 'presave/opendot.tar')
        : step.startsWith('cache only ') ? `records/back-${step.slice(11)}`
        : `old/${step}`
      const volume = step.split(' ')[0] as string
      if (volume !== 'userdata' && !plan.writable.includes(volume)) throw new Stop('E_STATE', `The Echo named an unknown rollback step: ${step}`)
      const first = step === 'userdata' ? await this.firstBackup(od) : null
      if (step === 'userdata' && !first && journal.provision !== 'done') {
        this.note('The Echo holds no first backup of its settings, so writing the keys changed nothing')
        return
      }
      if (first && first.sha256 !== journal.presave?.sha256) await this.keepFirst(od, first)
      const { file, sum, bytes } = first
        ? { file: od.path(first.file), sum: first.sha256, bytes: first.size }
        : await this.send(od, path, `Copying the old ${volume} to the memory of the Echo`)
      const done = volume === 'userdata' ? 'VERIFIED userdata/opendot restored, techo5-linux unchanged' : this.proof(volume, bytes, sum)
      const outcome = await this.flash(['rollback', volume, file, sum], `Bringing back ${volume}`)
      if (step === 'userdata' && !first && outcome.code === 1 && outcome.lines.some((line) => line.startsWith(DIFFERS))) {
        await od.remove('image')
        journal.verified.push(`Way back: ${LEFT}`)
        await this.persist()
        return
      }
      this.passed(outcome, [done])
      await od.remove(first?.file ?? 'image')
      journal.verified.push(`Way back: ${done}`)
      await this.persist()
      next = (await od.hello()).rolling
      if (next === step) throw new Stop('E_FLASH', `The Echo did not go on after the rollback step ${step}.`)
    }
  }

  private async keepFirst(od: Od1, first: { file: string; size: number; sha256: string }): Promise<void> {
    const { store } = this.host
    const known = this.journal.files[FIRST]?.sha256
    await save(store, FIRST, await od.get(first.file, first.size, first.sha256))
    const { sha256 } = await this.keep(FIRST, FIRST, 0)
    if (sha256 !== first.sha256) throw new Stop('E_DISK', `${FIRST} was not saved as the Echo sent it.`)
    await this.twice((second) => copyFile(store, second, FIRST))
    if (known !== sha256) await this.persist()
    this.confirmed(['presave/'])
    this.sealed()
  }

  private async beginRollback(od: Od1): Promise<string> {
    await this.must(['rollback', 'begin'], 'Starting the way back', [])
    const next = (await od.hello()).rolling
    if (next !== 'uboot_a' && next !== 'uboot_b') throw new Stop('E_FLASH', 'The Echo did not begin the way back with U-Boot.')
    return next
  }
}

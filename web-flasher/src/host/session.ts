import { openGate, type Download, type Gate, type Safe, type SessionRecord } from '../core/gate'
import type { Plan } from '../core/plan'
import { Stop } from '../core/stop'
import { fileOf } from './chosen'
import { takeTab, type LockEnvironment } from './guard'
import { openVault } from './vault'

const RECORD = 'session'

export const privateRecord = (
  folder: () => Promise<FileSystemDirectoryHandle> = () => navigator.storage.getDirectory(),
): SessionRecord => ({
  read: async () => {
    try {
      return await (await (await (await folder()).getFileHandle(RECORD)).getFile()).text()
    } catch (error) {
      if ((error as Error).name === 'NotFoundError') return null
      throw error
    }
  },
  write: async (phase) => {
    const out = await (await (await folder()).getFileHandle(RECORD, { create: true })).createWritable()
    await out.write(phase)
    await out.close()
  },
})

export interface Session extends Gate {
  close(): Promise<void>
}

export interface SessionOptions {
  rules: Plan
  download: Download
  record?: SessionRecord
  vault?: () => Safe
}

export const openSession = async (
  env: LockEnvironment,
  { rules, download, record = privateRecord(), vault = openVault }: SessionOptions,
): Promise<Session> => {
  if (!env.navigator.locks) throw new Stop('E_TAB', 'This browser cannot keep a second tab away from the Echo, so nothing is done with it.')
  let lost = (): void => {}
  const gone = new Promise<void>((resolve) => {
    lost = resolve
  })
  const release = await takeTab(env, lost)
  const ended = gone.then(() => {
    throw new Stop('E_TAB', 'This tab lost the flasher while it was opening. Close the other ones and reload the page.')
  })
  const gate = await Promise.race([openGate({ rules, record, vault, download, opened: fileOf }), ended]).catch((error: unknown) => {
    release()
    throw error
  })
  void gone.then(gate.end)
  return {
    ...gate.session,
    close: () => gate.end().then(release),
  }
}

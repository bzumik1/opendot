import { openGate, type Gate, type Safe, type SessionRecord } from '../core/gate'
import type { Plan } from '../core/plan'
import { Stop } from '../core/stop'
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
  close(): void
}

export interface SessionOptions {
  rules: Plan
  record?: SessionRecord
  vault?: () => Safe
}

export const openSession = async (
  env: LockEnvironment,
  { rules, record = privateRecord(), vault = openVault }: SessionOptions,
): Promise<Session> => {
  if (!env.navigator.locks) throw new Stop('E_TAB', 'This browser cannot keep a second tab away from the Echo, so nothing is done with it.')
  let lost = (): void => {}
  const gone = new Promise<void>((resolve) => {
    lost = resolve
  })
  const release = await takeTab(env, lost)
  const gate = await openGate({ rules, record, vault })
  void gone.then(gate.end)
  return {
    ...gate.session,
    close: () => {
      gate.end()
      release()
    },
  }
}

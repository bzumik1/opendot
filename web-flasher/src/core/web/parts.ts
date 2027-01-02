import type { Client } from '../backend'
import type { RamImage } from '../bl2usb'
import type { Bytes } from '../bytes'
import type { Clock } from '../clock'
import type { Hands, Way } from '../contact'
import type { Gate } from '../gate'
import type { Signed } from '../archive'
import type { Port, Tuning } from '../od1'
import type { Plan } from '../plan'
import type { Release } from '../release'
import type { Source } from '../store'
import type { Stamp } from '../uboot'

export type Stage = 'loader' | 'installer' | 'opendot'

export interface Cable<Handle> {
  factory: Hands<Handle>
  allowed(stage: Stage): Promise<boolean>
  ask(stage: Stage): Promise<boolean>
  next(stage: Stage, limit: number): Promise<Port>
}

export interface ReleaseFiles {
  release: Release
  signed: Signed
  image: RamImage
  stamps: { a: Stamp; b: Stamp }
  open(role: string): Promise<Source>
  load(role: string): Promise<Bytes>
}

export type LoadRelease = (progress: (done: number, total: number) => void) => Promise<ReleaseFiles>

export interface Session extends Gate {
  close(): Promise<void>
}

export interface Outside<Handle> {
  rules: Plan
  way: Way
  clock: Clock
  tuning: Partial<Tuning>
  cable: Cable<Handle>
  release: LoadRelease
  session: () => Promise<Session>
}

export interface WebClient extends Client {
  close(): Promise<void>
}

export type OpenWeb = <Handle>(outside: Outside<Handle>) => WebClient

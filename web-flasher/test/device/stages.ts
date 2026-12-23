import { afterAll, afterEach, beforeAll, expect } from 'vitest'
import { plan } from '../../src/core/plan'
import { Bench } from '../../testkit/node'

export const written = (verified: string[]): string[] =>
  verified.filter((line) => line.startsWith('VERIFIED ')).map((line) => line.split(' ')[1] as string)

export const isOld = (bench: Bench): void => {
  for (const { name } of plan.volumes) {
    expect(bench.torn(name), `${name} torn`).toBe(false)
    expect(bench.volume(name).equals(bench.original(name)), `${name} is the old content`).toBe(true)
  }
}

const make = (pair: boolean): Bench => {
  const bench = new Bench()
  bench.pair = pair
  return bench
}

const staged = <T extends string>(pair: boolean, ids: T[]): { make: () => Bench; from: (id: T) => Bench } => {
  const open: Bench[] = []
  const saved = new Map<string, Bench>()
  beforeAll(async () => {
    const bench = make(pair)
    for (const id of ids) {
      await bench.drive(await bench.engine(), id)
      saved.set(id, new Bench(bench))
    }
    bench.dispose()
  }, 300000)
  afterEach(() => {
    for (const bench of open.splice(0)) bench.dispose()
  })
  afterAll(() => {
    for (const bench of saved.values()) bench.dispose()
  })
  const add = (bench: Bench): Bench => {
    open.push(bench)
    return bench
  }
  return { make: () => add(make(pair)), from: (id) => add(new Bench(saved.get(id))) }
}

export const stages = <T extends string>(...ids: T[]) => staged(false, ids)
export const pairStages = <T extends string>(...ids: T[]) => staged(true, ids)

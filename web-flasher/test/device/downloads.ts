import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { expect } from 'vitest'
import type { Host } from '../../src/core/backend'
import { DownloadStore, type Store } from '../../src/core/store'
import type { Bench } from '../../testkit/node'

export const host = (bench: Bench, over: Partial<Host>): Host => Object.create(bench, Object.fromEntries(Object.entries(over).map(([name, value]) => [name, { value }]))) as Host

export const downloading = async (bench: Bench): Promise<{ host: Host; chosen: Map<string, File>; again: () => Promise<void> }> => {
  let offered: File[] = []
  const chosen = new Map<string, File>()
  const store = new DownloadStore((name, blob) => void offered.push(new File([blob], name)))
  for (const path of readdirSync(bench.store.root, { recursive: true }) as string[]) {
    const file = join(bench.store.root, path)
    if (statSync(file).isFile()) await store.confirm([new File([readFileSync(file)], `opendot--${path.replaceAll('/', '--')}`)])
  }
  return {
    host: host(bench, { store: store as Store, unconfirmed: () => store.unconfirmed(), seal: () => store.seal() }),
    chosen,
    again: async () => {
      const files = offered
      offered = []
      expect((await store.confirm(files)).refused).toEqual([])
      for (const file of files) chosen.set(file.name.replace(/-\d{4}\.json$/, '.json'), file)
    },
  }
}

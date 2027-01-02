import { readFileSync } from 'node:fs'
import { describe, expect, test } from 'vitest'
import offered from '../../shared/echo-commands.json' with { type: 'json' }

const read = (path: string): string => readFileSync(new URL(`../../../${path}`, import.meta.url), 'utf8')
const page = ['web-flasher/src/core/od1.ts', 'web-flasher/src/core/web/start.ts']
const companion = ['tools/opendot-flasher/src/core/od1.rs', 'tools/opendot-flasher/src/core/simple/start.rs']

describe('what runs on the Echo', () => {
  test('the list is sorted and names nothing twice', () => {
    for (const names of [offered.commands, offered.applets]) expect(names).toEqual([...new Set(names)].sort())
  })

  for (const path of ['web-flasher/shared/od1.sh', page[0] as string, companion[0] as string, 'tools/usb-flasher/opendot-flash.sh']) {
    test(`${path} uses only applets that the installer system has`, () => {
      const used = [...read(path).matchAll(/\bbusybox ([a-z0-9]+)/g)].map(([, name]) => name as string)
      expect(used.length).toBeGreaterThan(5)
      expect(used.filter((name) => !offered.applets.includes(name))).toEqual([])
    })
  }

  test('the page and the companion ask for the same lines about the watchdog, as the installer system writes them', () => {
    const init = read('tools/make-ram-linux-fit.sh')
    for (const line of ['no deadman, the watchdog is fed until a reset', 'watchdog open, fed every 5 s']) {
      expect(init).toContain(`log "${line}"`)
      for (const path of [page[1] as string, companion[1] as string]) expect(read(path), path).toMatch(new RegExp(`['"]${line}['"]`))
    }
    expect(init).toContain('log "watchdog not fed from here')
    for (const path of [page[1] as string, companion[1] as string]) expect(read(path), path).toMatch(/['"]watchdog not fed['"]/)
  })
})

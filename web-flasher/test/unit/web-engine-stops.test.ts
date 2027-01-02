import { describe, expect, test, vi } from 'vitest'
import { text } from '../../src/core/bytes'
import type { SoftUnit } from '../../testkit/soft-unit'
import { knownEcho, SAYS, type Job } from '../../testkit/known-echo'
import { LinkLost } from '../../src/core/stop'
import type { LoaderModel } from '../../testkit/soft-loader'
import { softUnit } from '../../testkit/soft-unit'
import { View } from '../../src/core/web/view'
import { codeOf, CONFIRM, webRig, type WebRig } from '../../testkit/web-rig'
import { endView, WEB_QUESTIONS } from '../../src/ui/simple/keys'

vi.mock('@noble/hashes/sha2.js', () => import('../../testkit/fast-sha'))
vi.mock('../../shared/plan.json', async (original) => (await import('../../testkit/small-plan')).small(await original(), { cache: 2 }))

const echo = knownEcho()

const refused = (): Job => ({ code: 1, lines: [`${SAYS}REFUSED: no`] })
const silent = (): Job => ({ code: 0, lines: [] })
const settled = (): Job => ({ code: 1, lines: [`${SAYS}REFUSED: userdata already holds techo5-linux.new`] })
const guarded = ({ code, lines }: Job): Job => ({ code, lines: lines.map((line) => line.replace('ro_mode 0', 'ro_mode 1')) })

const WRITES = /^(access \/run|provision|write|baseline)/

const promised = async (r: WebRig): Promise<void> => {
  const { problem, web } = r.simple()
  if (!problem || !web) throw new Error('the page did not stop')
  const end = endView(problem, web)
  expect(WEB_QUESTIONS.map(({ id }) => id)).toContain(end.entry)
  expect(web.installed).toBe(r.record.text === 'written')
  expect(end.again).toBe(!web.written && (problem.checks.length === 0 || problem.checks.join() === 'unread-block'))
  await r.client.close()
  const next = webRig(softUnit(echo), { kept: { shelf: r.shelf, record: r.record } })
  if (end.again) {
    await next.toSecond()
    expect(next.simple()).toMatchObject({ screen: 'second', web: { file: 'save', written: false } })
  }
  if (web.written) {
    expect(await codeOf(next.act({ go: 'check', confirm: CONFIRM }))).toBe(r.record.text === 'written' ? 'E_INSTALLED' : 'E_SESSION')
    expect(next.simple()).toMatchObject({ screen: 'stopped', web: { written: true } })
    expect(next.world.log).toEqual([])
  }
  await next.client.close()
}

const stops = async (change: (unit: SoftUnit, rig: WebRig) => void, code: string, kind: string) => {
  const unit = softUnit(echo)
  const r = webRig(unit)
  change(unit, r)
  expect(await codeOf(r.install())).toBe(code)
  expect(r.simple()).toMatchObject({ screen: 'stopped', problem: { code, kind }, canRestore: false })
  expect(r.simple().web?.written).toBe(unit.commands.some((command) => WRITES.test(command)))
  const sent = unit.commands.length
  for (const wanted of [{ go: 'retry' }, { go: 'backup' }, { go: 'save' }] as const) expect(await codeOf(r.act(wanted))).toBe('E_STATE')
  expect(unit.commands).toHaveLength(sent)
  await promised(r)
  return { unit, r }
}

const WRONG: [command: string, time: number, answer: (job: Job) => Job, code: string, kind: string][] = [
  ['attach', 1, refused, 'E_FLASH', 'retry'],
  ['status', 1, guarded, 'E_FLASHSTATE', 'retry'],
  ['verify system_a', 1, silent, 'E_FLASHSTATE', 'retry'],
  ['rollback factory', 1, silent, 'E_FLASH', 'retry'],
  ['detach', 1, refused, 'E_FLASH', 'retry'],
  ['attach', 2, refused, 'E_FLASH', 'retry'],
  ['verify uboot_b', 2, silent, 'E_FLASHSTATE', 'retry'],
  ['access check', 1, settled, 'E_DEVICE', 'help'],
  ['access check', 1, refused, 'E_FLASH', 'retry'],
  ['access check', 1, silent, 'E_FLASH', 'retry'],
  ['access /run', 1, silent, 'E_FLASH', 'restore'],
  ['provision', 1, silent, 'E_FLASH', 'restore'],
  ['baseline', 1, refused, 'E_FLASH', 'restore'],
  ['write system_b', 1, silent, 'E_FLASH', 'restore'],
  ['write boot_b', 1, silent, 'E_FLASH', 'restore'],
  ['write cache', 1, silent, 'E_FLASH', 'restore'],
  ['write system_a', 1, silent, 'E_FLASH', 'restore'],
  ['write boot_a', 1, silent, 'E_FLASH', 'restore'],
  ['write cache', 2, silent, 'E_FLASH', 'restore'],
  ['verify boot_a', 3, silent, 'E_FLASHSTATE', 'restore'],
  ['detach', 2, refused, 'E_FLASH', 'restore'],
  ['attach', 3, refused, 'E_FLASH', 'restore'],
  ['verify cache', 4, silent, 'E_FLASHSTATE', 'restore'],
  ['write-pair', 1, silent, 'E_FLASH', 'restore'],
  ['verify-pair', 1, silent, 'E_FLASH', 'restore'],
  ['detach', 3, refused, 'E_FLASH', 'restore'],
]

describe('a wrong answer is the last thing that happens', () => {
  test.each(WRONG)('%s, time %i', async (command, time, answer, code, kind) => {
    let seen = 0
    const { unit } = await stops((soft) => {
      soft.faults.wrong = (job, args) => (args.join(' ').startsWith(command) && ++seen === time ? answer(job) : job)
    }, code, kind)
    expect(seen).toBe(time)
    expect(unit.commands.at(-1)?.startsWith(command)).toBe(true)
  })
})

const STUCK: [command: string, written: boolean][] = [
  ['verify system_a', false],
  ['access /run', true],
  ['write system_b', true],
  ['write-pair', true],
]

describe('the Echo stays on the cable but takes no more data', () => {
  test.each(STUCK)('from %s on', async (command, written) => {
    let stuck = false
    let refused = 0
    const { unit, r } = await stops((soft, rig) => {
      const next = rig.world.cable.next
      rig.world.cable.next = async (stage, limit) => {
        const port = await next(stage, limit)
        const send: typeof port.send = async (data, ready) => {
          if (!stuck) return port.send(data, ready)
          refused += 1
          throw new LinkLost()
        }
        return { ...port, send }
      }
      soft.faults.wrong = (job, args) => {
        stuck ||= args.join(' ').startsWith(command)
        return job
      }
    }, 'E_LINK', 'retry')
    expect(unit.commands.at(-1)?.startsWith(command)).toBe(true)
    expect(refused).toBe(1)
    expect(r.simple()).toMatchObject({ problem: { interrupted: written }, web: { written } })
  })
})

describe('a stop between the last check and the first write', () => {
  test('the browser cannot note that writing begins', async () => {
    const { unit, r } = await stops((_, rig) => {
      let kept = rig.record.text
      Object.defineProperty(rig.record, 'text', {
        get: () => kept,
        set: (text: string) => {
          if (text === 'writing') throw new Error('full')
          kept = text
        },
      })
    }, 'E_DISK', 'retry')
    expect(unit.commands.at(-1)).toBe('access check')
    expect(r.record.text).toBe('attached')
    expect(r.simple().problem?.interrupted).toBe(false)
  })

  test('the cable goes while the access files are sent', async () => {
    const { unit, r } = await stops((soft, rig) => {
      let checked = false
      const next = rig.world.cable.next
      rig.world.cable.next = async (stage, limit) => {
        const port = await next(stage, limit)
        return {
          ...port,
          send: (data, ready) => {
            if (checked && text(data).includes('access')) rig.world.cut()
            return port.send(data, ready)
          },
        }
      }
      soft.faults.wrong = (job, args) => {
        checked ||= args.join(' ') === 'access check'
        return job
      }
    }, 'E_LINK', 'retry')
    expect(unit.commands.at(-1)).toBe('access check')
    expect(r.record.text).toBe('attached')
  })
})

const atPlug = (r: WebRig, why: string, phase: string, run: () => void): void => {
  let done = false
  r.client.subscribe(() => {
    const { plug } = r.simple()
    if (done || plug?.why !== why || plug.phase !== phase) return
    done = true
    queueMicrotask(run)
  })
}

const loaderAt = (r: WebRig, time: number, change: Partial<LoaderModel>): void => {
  r.world.answers.loader = (model, count) => {
    if (count === time) Object.assign(model, change)
  }
}

describe('a start that is not the planned one', () => {
  test('the power is never cut', async () => {
    const { unit } = await stops((_, r) => atPlug(r, 'backed-up', 'unplug', () => (r.person.cuts = false)), 'E_POWER', 'plug')
    expect(unit.commands.at(-1)).toBe('detach')
  })

  test('the power comes back in the countdown', async () => {
    const { unit } = await stops((_, r) => atPlug(r, 'backed-up', 'wait', () => r.world.give()), 'E_POWER', 'plug')
    expect(unit.commands.at(-1)).toBe('detach')
  })

  test.each(['backed-up', 'checked'])('the Echo is not seen after the power returned, plug %s', async (why) => {
    const { unit } = await stops((_, r) => atPlug(r, why, 'wait', () => (r.person.plugs = false)), 'E_BL2', 'plug')
    expect(unit.commands.at(-1)).toBe('detach')
  })

  test('the Echo does not come back after the planned restart', async () => {
    const { unit } = await stops((soft, r) => (soft.faults.reboot = () => void r.clock.advance(60000)), 'E_BL2', 'plug')
    expect(unit.commands.at(-1)).toBe('detach')
  })

  test('the loader had already worked with the flash', async () => {
    const { unit } = await stops((_, r) => loaderAt(r, 1, { nand: 'read' }), 'E_POWER', 'plug')
    expect(unit.commands).toEqual([])
  })

  test('the loader is still the one of the last start', async () => {
    const boot = 'ab'.repeat(16)
    const { unit } = await stops((_, r) => {
      r.world.answers.loader = (model) => void (model.boot = boot)
    }, 'E_POWER', 'plug')
    expect(unit.commands.at(-1)).toBe('detach')
  })

  test.each([2, 4])('another Echo is connected at start %i', async (time) => {
    const { unit } = await stops((soft, r) => {
      r.world.answers.loader = (_, count) => {
        if (count === time) soft.state.unit = 'f'.repeat(64)
      }
    }, 'E_DEVICE', 'help')
    expect(unit.commands.at(-1)).toMatch(/^attach /)
  })
})

const parts = (r: WebRig): string[] => {
  const seen: string[] = []
  r.client.subscribe(() => {
    const { screen, work } = r.simple()
    const now = work?.part ?? screen
    if (seen.at(-1) !== now) seen.push(now)
  })
  return seen
}

describe('the loader takes the start, but the original software comes up instead of the installer system', () => {
  test.each([
    [1, 'answered', null],
    [2, 'answered', 'detach'],
    [4, 'answered', 'detach'],
    [1, 'not answered', null],
    [2, 'not answered', 'detach'],
    [4, 'not answered', 'detach'],
  ] as const)('start %i, the command was %s', async (time, answer, last) => {
    let seen: string[] = []
    const asked = new Set<string | null | undefined>()
    const { unit, r } = await stops((_, rig) => {
      const back = (): void => {
        seen.length = 0
        rig.client.subscribe(() => asked.add(rig.simple().web?.allow))
        rig.world.cut()
        rig.world.give()
      }
      seen = parts(rig)
      loaderAt(rig, time, { onStart: () => (answer === 'answered' ? void rig.clock.after(200, back) : back()) })
    }, 'E_BL2', 'plug')
    expect(unit.commands.at(-1) ?? null).toBe(last)
    expect(r.world.log.filter((line) => !line.startsWith('ask')).slice(-3)).toEqual(['cut', 'power', 'flash'])
    expect(seen.filter((part) => part !== 'flasher')).toEqual(['stopped'])
    expect(r.simple().web?.written).toBe(time === 4)
    expect(asked).toContain('installer')
  })
})

describe('an installer system that is not the known one', () => {
  test('another tool on the cable gets no helper', async () => {
    let sent = ''
    const { unit } = await stops((soft, r) => {
      soft.faults.tool = '0'.repeat(64)
      r.world.answers.installer = (port) => ({
        ...port,
        send: (data, ready) => {
          sent += text(data)
          return port.send(data, ready)
        },
      })
    }, 'E_TOOL', 'plug')
    expect(sent).toContain('OD1P')
    expect(sent).not.toContain('od1.sh')
    expect(unit.commands).toEqual([])
  })

  test.each([
    ['says nothing about it', () => ''],
    ['would reset after a time', (log: string) => log.replace('no deadman', 'deadman 600 s')],
    ['did not open it', (log: string) => log.replace('watchdog open, fed every 5 s', 'watchdog not fed from here, the board resets soon')],
    ['does not say that it opened it', (log: string) => log.replace('watchdog open, fed every 5 s', 'up')],
    ['stopped feeding it', (log: string) => `${log}watchdog not fed from here, the board resets soon\n`],
  ])('the flash is not even read when the system at the watchdog %s', async (_, log) => {
    const { unit } = await stops((soft) => (soft.faults.log = log(soft.faults.log)), 'E_DEVICE', 'help')
    expect(unit.commands).toEqual([])
  })

  test('the flash is not even read when the answer about the watchdog stays damaged', async () => {
    const asked: string[] = []
    const { unit } = await stops((soft) => {
      soft.faults.count = (wanted, count) => {
        asked.push(wanted)
        return wanted === 'watchdog not fed' ? '' : `${count}`
      }
    }, 'E_HASH', 'retry')
    expect(unit.commands).toEqual([])
    expect(asked.filter((wanted) => wanted === 'watchdog not fed').length).toBeGreaterThan(1)
  })

  test('one damaged answer about the watchdog is asked for again', async () => {
    const unit = softUnit(echo)
    const r = webRig(unit)
    let damaged = 0
    unit.faults.count = (wanted, count) => (wanted === 'watchdog not fed' && damaged++ === 0 ? '' : `${count}`)
    await r.toSecond()
    expect(r.simple()).toMatchObject({ screen: 'second', problem: null })
    expect(damaged).toBeGreaterThan(1)
    await r.client.close()
  })

  test('without its write guard the flash is not even read', async () => {
    const { unit } = await stops((soft) => (soft.faults.flags = '0x800'), 'E_DEVICE', 'help')
    expect(unit.commands).toEqual([])
  })
})

test.each(['reading', 'stored-copy', 'saved-file'])('a cable lost during the step %s leaves the end on the screen', async (part) => {
  const unit = softUnit(echo)
  const r = webRig(unit)
  let cut = false
  r.client.subscribe(() => {
    const { work } = r.simple()
    if (cut || work?.part !== part || work.done === 0) return
    cut = true
    queueMicrotask(() => r.world.cut())
  })
  expect(await codeOf(r.install())).toBe('E_LINK')
  await new Promise((resolve) => setTimeout(resolve, 500))
  expect(r.simple()).toMatchObject({ screen: 'stopped', work: null, problem: { code: 'E_LINK' } })
  await promised(r)
})

test.each<[string, (view: View) => void]>([
  ['work', (view) => view.work('reading', 1, 2)],
  ['unplugging', (view) => view.plug({ why: 'backed-up', phase: 'unplug', seconds: 0 })],
  ['rest', (view) => view.rest('second')],
])('late %s leaves the end on the screen', (_, late) => {
  const view = new View()
  view.stopped({ code: 'E_LINK', kind: 'help', checks: [], interrupted: false })
  const end = view.simple
  late(view)
  expect(view.simple).toEqual(end)
})

test('a cable lost while the note of the writing is stored counts as written, and nothing is sent', async () => {
  const unit = softUnit(echo)
  const r = webRig(unit)
  let store = (): void => {}
  r.storing.before = (phase) => {
    if (phase !== 'writing') return Promise.resolve()
    r.world.cut()
    return new Promise((resolve) => (store = resolve))
  }
  expect(await codeOf(r.install())).toBe('E_LINK')
  expect(r.simple()).toMatchObject({ screen: 'stopped', web: { written: true, installed: false } })
  store()
  await new Promise((resolve) => setTimeout(resolve, 50))
  expect(r.record.text).toBe('writing')
  expect(unit.commands.some((command) => WRITES.test(command))).toBe(false)
  await promised(r)
})

test('OpenDot is not called installed when the note of it cannot be stored', async () => {
  const unit = softUnit(echo)
  const r = webRig(unit)
  r.storing.before = async (phase) => {
    if (phase === 'written') throw new Error('full')
  }
  expect(await codeOf(r.install())).toBe('E_DISK')
  expect(r.record.text).toBe('writing')
  expect(r.simple()).toMatchObject({ screen: 'stopped', web: { written: true, installed: false } })
  await promised(r)
})

test.each([['unnamed-data', 'data'], ['unread-block', 'unread']] as const)('a block of %s ends the installation before the backup is offered', async (name, headless) => {
  const unit = softUnit(knownEcho({ headless }))
  const r = webRig(unit)
  expect(await codeOf(r.toSecond())).toBe('E_BACKUP')
  expect(r.simple()).toMatchObject({ screen: 'stopped', problem: { code: 'E_BACKUP', checks: [name] }, web: { written: false }, canRestore: false })
  expect(r.saved).toEqual([])
  expect(unit.commands.some((command) => WRITES.test(command))).toBe(false)
  await promised(r)
})

test('an Echo that already holds a part of OpenDot gets no backup called its own software', async () => {
  const unit = softUnit(knownEcho({ records: [0] }))
  const r = webRig(unit)
  expect(await codeOf(r.toSecond())).toBe('E_DEVICE')
  const { problem, web } = r.simple()
  expect(problem?.checks).toEqual(['opendot'])
  expect(r.saved).toEqual([])
  expect(unit.commands).toEqual([])
  expect(endView(problem as NonNullable<typeof problem>, web as NonNullable<typeof web>)).toMatchObject({ reason: 'ended.reason.present', again: false })
})

test('a dry run that chooses the other slot keeps the loaders as they are', async () => {
  const { unit } = await stops((_, r) => loaderAt(r, 3, { dryRun: () => 'slot=a,act=BOOT,rec=2,fit=ok,fc=0' }), 'E_DRYRUN', 'restore')
  expect(unit.commands.at(-1)).toBe('detach')
  expect(unit.commands.some((line) => line.startsWith('write-pair'))).toBe(false)
})

test('without the click for the permission nothing goes on', async () => {
  const { unit } = await stops((_, r) => (r.person.allows = false), 'E_BL2', 'plug')
  expect(unit.commands).toEqual([])
})

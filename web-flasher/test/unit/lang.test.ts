import { readdirSync, readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { describe, expect, test } from 'vitest'
import { RETURN_LIMIT } from '../../src/core/web/finish'
import { PERMISSION_LIMIT } from '../../src/core/web/run'
import { givenLanguage } from '../../src/host/fragment'
import { languages, pickLanguage, plural, translate, type Tree } from '../../src/ui/lang/index'
import { passwordError, ssidError } from '../../src/ui/simple/form'
import { announced, CODES, codeKey, FAULTS, KIND, outcome, PART, endView, PHASE, POINT_TEXT, QUESTIONS, refusedKey, STAGES, stopView, WEB_QUESTIONS, WEB_WHY, WHY, workTitle } from '../../src/ui/simple/keys'
import type { Simple } from '../../src/core/backend'

const source = fileURLToPath(new URL('../../src', import.meta.url))

const flat = (tree: Tree, prefix = ''): [string, string][] =>
  Object.entries(tree).flatMap(([key, value]) => (typeof value === 'string' ? [[`${prefix}${key}`, value] as [string, string]] : flat(value, `${prefix}${key}.`)))

const FORMS = ['few', 'many', 'one', 'other']
const plurals = (tree: Tree, prefix = ''): [string, Tree][] =>
  Object.entries(tree).flatMap(([key, value]) => {
    if (typeof value === 'string') return []
    return typeof value.one === 'string' && typeof value.other === 'string' ? [[`${prefix}${key}`, value] as [string, Tree]] : plurals(value, `${prefix}${key}.`)
  })

const holes = (text: string): string[] => [...text.matchAll(/\{[a-z]+\}/g)].map((found) => found[0]).sort()

const files = readdirSync(source, { recursive: true, encoding: 'utf8' }).filter((name) => /\.tsx?$/.test(name) && /^ui[/\\](simple|lang|app\.tsx)/.test(name))
const code = files.map((name) => readFileSync(`${source}/${name}`, 'utf8')).join('\n')
const literals = new Set([...code.matchAll(/'([a-zA-Z]+(?:\.[\w-]+)+)'|\bt\('([a-z]+)'\)/g)].map((found) => (found[1] ?? found[2]) as string))
const patterns = [...code.matchAll(/`([a-z]+\.\$\{[^}]+\}(?:\.[a-z]+)?)`/g)].map(
  (found) => new RegExp(`^${(found[1] as string).replace(/\$\{[^}]+\}/, '[\\w-]+').replace(/\./g, '\\.')}$`),
)
const used = (key: string): boolean => literals.has(key) || patterns.some((pattern) => pattern.test(key))

const en = languages.en as Tree
const keys = flat(en).map(([key]) => key)
const pluralKeys = plurals(en).map(([key]) => key)

describe('language files', () => {
  test('English and Czech are there', () => {
    expect(Object.keys(languages).sort()).toEqual(['cs', 'en'])
  })

  for (const [name, tree] of Object.entries(languages)) {
    test(`${name} has every key and the same placeholders`, () => {
      const own = new Map(flat(tree))
      expect([...own.keys()].sort()).toEqual([...keys].sort())
      for (const [key, text] of flat(en)) {
        expect(own.get(key)?.trim(), key).not.toBe('')
        expect(holes(own.get(key) ?? ''), key).toEqual(holes(text))
      }
    })

    test(`${name} has complete plural forms`, () => {
      const found = plurals(tree)
      expect(found.map(([key]) => key)).toEqual(pluralKeys)
      for (const [key, forms] of found) {
        expect(Object.keys(forms).sort(), key).toEqual(FORMS)
        for (const category of new Intl.PluralRules(name).resolvedOptions().pluralCategories) expect(Object.keys(forms), `${key}.${category}`).toContain(category)
      }
    })

    test(`${name} has no technical words`, () => {
      const banned = /\b(slots?|NAND|SHA(-?256)?|U-?Boot|fastboot|nonce|trial|record|SSH|terminal|flash(ed|er|ing)?|kernel)\b/i
      for (const [key, text] of flat(tree)) {
        expect(text.replace(/flash dis[^\s,.]*/gi, ''), key).not.toMatch(banned)
        expect(text, key).not.toMatch(/\bFIT\b/)
      }
    })
  }

  test('every key is used by the page', () => {
    const own = keys.filter((key) => !key.startsWith('language.') && !pluralKeys.some((parent) => key.startsWith(`${parent}.`)))
    expect([...own, ...pluralKeys].filter((key) => !used(key))).toEqual([])
  })

  test('no key that the page names is missing', () => {
    const known = new Set([...keys, ...pluralKeys])
    const named = [...literals].filter((key) => (key.split('.')[0] as string) in en)
    expect(named.filter((key) => !known.has(key))).toEqual([])
  })
})

describe('texts of the states', () => {
  const has = (key: string): void => {
    for (const name of Object.keys(languages)) expect(translate(name, key), `${name} ${key}`).not.toBe(key)
  }

  test('every reason, phase, part, stage, kind, point, fault and question has a text', () => {
    for (const key of [...Object.values(WHY), ...Object.values(PART), ...Object.values(STAGES), ...Object.values(FAULTS)]) has(key)
    for (const entry of [...Object.values(PHASE), ...Object.values(POINT_TEXT)]) {
      has(entry.title)
      has(entry.text)
    }
    for (const entry of Object.values(KIND)) {
      has(entry.next)
      has(entry.button)
    }
    for (const entry of [...QUESTIONS, ...WEB_QUESTIONS]) {
      has(entry.q)
      has(entry.a)
    }
    for (const restoring of [false, true]) for (const stage of [1, 2, 3, 4] as const) has(workTitle(restoring, stage))
  })

  test('every screen has a title', () => {
    const titles = {
      check: 'check.title',
      plug: 'plug.unplug.title',
      working: 'work.title.install',
      backup: 'backup.title',
      second: 'second.title',
      install: 'install.title',
      done: 'done.started.title',
      restore: 'restore.title',
      restored: 'restored.title',
      stopped: 'stopped.title',
    } satisfies Record<import('../../src/core/backend').Screen, string>
    Object.values(titles).forEach(has)
  })

  test('known codes have their own text and unknown ones a general one', () => {
    Object.values(CODES).forEach(has)
    expect(codeKey('E_NEVER_SEEN')).toBe('stopped.codes.unknown')
    expect(codeKey('toString')).toBe('stopped.codes.unknown')
    has('stopped.codes.unknown')
  })

  test('only a checked result counts as fully done', () => {
    expect(outcome({ started: true, reserve: 'checked', name: '' })).toBe('started')
    expect(outcome({ started: true, reserve: 'unknown', name: '' })).toBe('unchecked')
    expect(outcome({ started: true, reserve: 'waiting', name: '' })).toBe('waiting')
    expect(outcome({ started: false, reserve: 'checked', name: '' })).toBe('unverified')
    expect(outcome(null)).toBe('unverified')
  })
})

describe('stops and results', () => {
  const problem = (code: string, checks: string[] = []) => ({ code, kind: 'help' as const, checks, interrupted: false })

  test('other software opens its own help entry', () => {
    expect(stopView(problem('E_DEVICE', ['misc']))).toMatchObject({ text: 'stopped.differs', action: 'help', entry: 'other' })
    expect(stopView(problem('E_DEVICE'))).toMatchObject({ text: 'stopped.codes.E_DEVICE', entry: 'stop' })
    expect(stopView(problem('E_DEVICE', ['volume-table']))).toMatchObject({ next: 'stopped.earlier', action: 'help', entry: 'other' })
    expect(stopView(problem('E_DEVICE'))).not.toHaveProperty('next')
    expect(stopView(problem('E_DEVICE', ['volume-table']), true)).not.toHaveProperty('next')
  })

  const CUT = {
    en: { warning: 'an earlier installation of OpenDot or an earlier return of the original software did not finish on this Echo, and the Echo has not started normally since then', own: 'If that installation, or a return of the original software, did not finish', unplug: /unplug the power/i },
    cs: { warning: 'dřív nedokončila instalace OpenDotu nebo návrat původního softwaru a Echo se od té doby normálně nespustilo', own: 'Pokud se ta instalace nebo návrat původního softwaru nedokončily', unplug: /odpojte napájení/i },
  }

  test.each(['en', 'cs'] as const)('no advice to unplug comes before the warning about an installation or a return that did not finish (%s)', (name) => {
    const { warning, own, unplug } = CUT[name]
    for (const [key, sentence] of [
      ['stopped.uncertain.next', warning], ['stopped.unnamed.next', warning], ['help.other.a', warning], ['help.unnamed.a', warning],
      ['web.questions.stop.a', warning], ['help.earlier.a', own],
    ] as const) {
      const text = translate(name, key)
      expect(text.indexOf(sentence), key).toBeGreaterThan(-1)
      expect(text.search(unplug), key).toBeGreaterThan(text.indexOf(sentence))
    }
    expect(translate(name, 'ended.clean.earlier')).toContain(warning)
  })

  test('the companion says that an earlier installation may have replaced the original software', () => {
    expect(stopView(problem('E_DEVICE', ['opendot']))).toMatchObject({ title: 'stopped.title', text: 'ended.reason.present', next: 'stopped.earlier', action: 'help', entry: 'earlier' })
    expect(stopView(problem('E_DEVICE', ['userdata']))).toMatchObject({ title: 'stopped.title', text: 'ended.reason.leftover', next: 'stopped.earlier', action: 'help', entry: 'earlier' })
    expect(stopView(problem('E_DEVICE', ['userdata', 'misc']))).toMatchObject({ text: 'stopped.differs', entry: 'other' })
    expect(stopView(problem('E_DEVICE', ['userdata']), true)).toMatchObject({ title: 'stopped.back', text: 'stopped.differs', entry: 'other' })
  })

  test('settings of the Echo that could not be checked are not called an earlier installation', () => {
    expect(stopView(problem('E_DEVICE', ['userdata-state']))).toMatchObject({ text: 'stopped.differs', action: 'help', entry: 'other' })
  })

  test('an uncertain part of the backup says how to make a new one', () => {
    const view = stopView({ ...problem('E_BACKUP', ['boot_a']), kind: 'retry' })
    expect(view).toEqual({ title: 'stopped.title', text: 'stopped.uncertain.text', next: 'stopped.uncertain.next', action: 'retry', entry: null, light: 'alarm', key: false, cut: false })
    for (const name of Object.keys(languages)) {
      for (const key of [view.text as string, view.next as string]) expect(translate(name, key), `${name} ${key}`).not.toBe(key)
      expect(translate(name, view.next as string), name).toContain(translate(name, 'stopped.retry.button'))
    }
    expect(announced({ screen: 'stopped', restoring: false, plug: null, problem: { ...problem('E_BACKUP', ['boot_a']), kind: 'retry' } } as unknown as Simple)).toEqual(['stopped.title', 'stopped.uncertain.text', 'stopped.uncertain.next'])
    expect(stopView(problem('E_BACKUP'))).toMatchObject({ text: 'stopped.codes.E_BACKUP', entry: 'stop' })
  })

  for (const checks of [['unnamed-data'], ['unnamed-data', 'boot_a'], ['flash', 'unnamed-data']]) {
    test(`data that belongs to nothing known offers the help and no retry (${checks.join(', ')})`, () => {
      const found = { ...problem('E_BACKUP', checks), kind: 'retry' as const }
      const view = stopView(found)
      expect(view).toEqual({ title: 'stopped.title', text: 'stopped.unnamed.text', next: 'stopped.unnamed.next', action: 'help', entry: 'unnamed', light: 'alarm', key: false, cut: false })
      expect(announced({ screen: 'stopped', restoring: false, plug: null, problem: found } as unknown as Simple)).toEqual(['stopped.title', 'stopped.unnamed.text', 'stopped.unnamed.next'])
      const answer = QUESTIONS.find(({ id }) => id === 'unnamed')
      for (const name of Object.keys(languages)) {
        for (const key of ['stopped.unnamed.text', 'stopped.unnamed.next', answer?.q as string, answer?.a as string]) {
          expect(translate(name, key), `${name} ${key}`).not.toBe(key)
          expect(translate(name, key), `${name} ${key}`).not.toContain(translate(name, 'stopped.retry.button'))
        }
      }
    })
  }

  for (const checks of [['flash'], ['flash', 'idme_nand'], ['boot_a'], ['unread-block']]) {
    test(`another uncertain backup keeps its advice (${checks.join(', ')})`, () => {
      expect(stopView({ ...problem('E_BACKUP', checks), kind: 'retry' })).toMatchObject({ next: 'stopped.uncertain.next', action: 'retry', entry: null })
    })
  }

  test('no text promises a return that the program can refuse', () => {
    const refusal: Record<string, RegExp> = { en: /it stops|refuses|cannot bring it back/, cs: /zastaví se|odmítne|vrátit nedokáže/ }
    const written: Record<string, RegExp> = { en: /already have written.*both cables connected/, cs: /už mohl do Echa zapisovat.*oba kabely nechte připojené/ }
    const promise: Record<string, RegExp> = { en: /restore|original software/i, cs: /obnov|původní/i }
    expect(Object.keys(refusal).sort()).toEqual(Object.keys(languages).sort())
    for (const name of Object.keys(languages)) {
      for (const key of ['restore.text', 'help.back.a', 'help.other.a']) expect(translate(name, key), `${name} ${key}`).toMatch(refusal[name] as RegExp)
      expect(translate(name, 'plug.why.backed-up'), name).not.toMatch(promise[name] as RegExp)
      expect(translate(name, 'help.other.a'), name).toMatch(written[name] as RegExp)
    }
    expect(stopView(problem('E_DEVICE', ['misc']), true)).toMatchObject({ title: 'stopped.back', action: 'help', entry: 'other' })
  })

  test('a missing address opens its help, keeps the key and offers no retry', () => {
    expect(stopView({ ...problem('E_ADDRESS'), kind: 'retry' })).toEqual({
      title: 'stopped.address.title',
      text: 'stopped.address.text',
      action: 'help',
      entry: 'address',
      light: 'idle',
      key: true,
      cut: false,
    })
  })

  test('an unconfirmed return opens its help and offers no retry', () => {
    expect(stopView({ ...problem('E_RETURN'), kind: 'retry' })).toMatchObject({ title: 'stopped.unconfirmed.title', action: 'help', entry: 'return', key: false })
  })

  test('an interrupted write offers the retry before the cut', () => {
    const plug = { ...problem('E_POWER'), kind: 'plug' as const }
    expect(stopView({ ...plug, interrupted: true })).toMatchObject({ title: 'stopped.interrupted.title', action: 'retry', cut: true })
    expect(stopView(plug)).toMatchObject({ title: 'stopped.title', action: 'plug', cut: false })
  })

  test('the help has the entries of the stops', () => {
    expect(QUESTIONS.map((entry) => entry.id)).toEqual(expect.arrayContaining(['other', 'earlier', 'unverified', 'address', 'return', 'stop']))
  })
})

const CLEAN = { written: false, installed: false }
const WRITING = { written: true, installed: false }
const INSTALLED = { written: true, installed: true }

describe('the end of an installation in the page', () => {
  const problem = (code: string, checks: string[] = []) => ({ code, kind: 'retry' as const, checks, interrupted: false })

  test('every code says what happened and what to do, in both languages', () => {
    for (const code of [...Object.keys(CODES), 'E_ADDRESS', 'E_RETURN', 'E_INSTALLED', 'E_NEVER_SEEN']) {
      for (const at of [CLEAN, WRITING, INSTALLED]) {
        for (const checks of [[], ['misc'], ['userdata'], ['opendot']]) {
          const { title, reason, state, steps } = endView(problem(code, checks), at)
          for (const key of [title, reason, state, ...steps]) {
            for (const name of Object.keys(languages)) expect(translate(name, key), `${name} ${key}`).not.toBe(key)
          }
        }
      }
    }
  })

  test('only an installation that has written nothing can begin again', () => {
    for (const code of [...Object.keys(CODES), 'E_ADDRESS', 'E_RETURN']) {
      expect(endView(problem(code), WRITING).again, code).toBe(false)
      expect(endView(problem(code), WRITING).steps, code).toContain('ended.written.again')
    }
    expect(endView(problem('E_BL2'), CLEAN)).toMatchObject({ reason: 'ended.reason.missed', state: 'ended.clean.state', again: true })
    expect(endView(problem('E_BACKUP', ['unread-block']), CLEAN)).toMatchObject({ reason: 'stopped.uncertain.text', again: true, report: false, steps: ['ended.clean.earlier', 'ended.clean.power', 'ended.clean.again'] })
    for (const checks of [['unnamed-data'], ['unnamed-data', 'unread-block']]) {
      const end = endView(problem('E_BACKUP', checks), CLEAN)
      expect(end).toMatchObject({ reason: 'stopped.unnamed.text', entry: 'other', again: false, report: false })
      expect(end.steps).toEqual(['ended.clean.earlier', 'ended.clean.power', 'ended.clean.unfit'])
    }
    expect(endView(problem('E_DEVICE', ['misc']), CLEAN)).toMatchObject({ reason: 'stopped.differs', again: false })
  })

  test('no text tells more than the page knows', () => {
    expect(endView(problem('E_FLASH'), CLEAN).reason).toBe('ended.reason.before')
    expect(endView(problem('E_FLASH'), WRITING).reason).toBe('ended.reason.step')
    expect(endView(problem('E_FLASHSTATE'), INSTALLED).reason).toBe('ended.reason.report')
    expect(endView(problem('E_INSTALLED'), WRITING).steps).toEqual(['ended.finished.open', 'ended.written.backup'])
    expect(WEB_WHY['backed-up']).not.toBe(WHY['backed-up'])
  })

  test('the key stays at hand once OpenDot has answered', () => {
    for (const code of ['E_LINK', 'E_POWER', 'E_FLASHSTATE', 'E_ADDRESS', 'E_RETURN']) {
      expect(endView(problem(code), INSTALLED), code).toMatchObject({ state: 'ended.installed.state', again: false, key: true })
      expect(endView(problem(code), WRITING), code).toMatchObject({ state: 'ended.written.state', again: false, key: false })
    }
    expect(endView(problem('E_ADDRESS'), INSTALLED)).toMatchObject({ title: 'stopped.address.title', state: 'ended.installed.state', key: true })
    expect(endView(problem('E_RETURN'), INSTALLED)).toMatchObject({ title: 'stopped.unconfirmed.title', state: 'ended.installed.state', key: true })
    expect(endView(problem('E_SESSION'), WRITING)).toMatchObject({ reason: 'ended.reason.earlier', key: false })
  })

  test('an Echo with files of an earlier installation is not called unknown software', () => {
    const left = endView(problem('E_DEVICE', ['userdata']), CLEAN)
    expect(left).toMatchObject({ reason: 'ended.reason.leftover', report: false, again: false, entry: 'other' })
    expect(endView(problem('E_DEVICE', ['misc']), CLEAN)).toMatchObject({ reason: 'stopped.differs', report: true })
    expect(left.steps[0]).toBe('ended.clean.earlier')
    const present = endView(problem('E_DEVICE', ['opendot']), CLEAN)
    expect(present).toMatchObject({ reason: 'ended.reason.present', report: false, again: false, entry: 'other' })
    expect(present.steps[0]).toBe('ended.clean.earlier')
    expect(endView(problem('E_FLASHSTATE'), CLEAN).steps).toEqual(['ended.clean.earlier', 'ended.clean.power', 'ended.clean.again'])
    for (const code of ['E_LINK', 'E_FLASH', 'E_HASH', 'E_STATE', 'E_DISK', 'E_TAB']) {
      expect(endView(problem(code), CLEAN).steps, code).toEqual(['ended.clean.earlier', 'ended.clean.power', 'ended.clean.again'])
    }
    expect(endView(problem('E_BL2'), CLEAN).steps).toEqual(['ended.clean.power', 'ended.clean.again'])
  })

  test('the limits in the texts are the ones of the program', () => {
    for (const name of Object.keys(languages)) {
      expect(translate(name, 'allow.end'), name).toContain(` ${PERMISSION_LIMIT / 60000} `)
      expect(translate(name, 'allow.endInstalled'), name).toContain(` ${RETURN_LIMIT / 60000} `)
    }
  })

  test('a finished installation is not called an early end when the page is opened again', () => {
    expect(endView(problem('E_INSTALLED'), WRITING)).toMatchObject({ title: 'ended.finished.title', again: false })
  })

  test('the help of the page has the entry that its last screen opens', () => {
    expect(WEB_QUESTIONS.map((entry) => entry.id)).toContain('unverified')
  })

  test('a screen reader hears the end and not the steps of the program', () => {
    const simple = { screen: 'stopped', restoring: false, plug: null, problem: problem('E_FLASH'), web: { contact: null, allow: null, file: null, ...WRITING } }
    expect(announced(simple as unknown as Simple)).toEqual(['ended.title', 'ended.reason.step', 'ended.written.state'])
  })

  test('a wrong backup file is called wrong, not missing', () => {
    const showing = { web: { contact: null, allow: null, file: 'show', ...CLEAN } } as unknown as Simple
    expect(refusedKey('E_FILE', showing)).toBe('show.wrong')
    expect(refusedKey('E_KEYS', showing)).toBe('stopped.codes.E_KEYS')
    expect(refusedKey('E_STATE', showing)).toBe('web.behind')
    expect(refusedKey('E_FILE', {} as Simple)).toBe('stopped.codes.E_FILE')
  })
})

describe('choice of the language', () => {
  const all = ['cs', 'en']

  test('the value of the program wins, then the saved one, then the browser, then English', () => {
    expect(pickLanguage(all, 'cs', 'en', ['en'])).toBe('cs')
    expect(pickLanguage(all, null, 'cs', ['en'])).toBe('cs')
    expect(pickLanguage(all, null, null, ['de-DE', 'cs-CZ', 'en'])).toBe('cs')
    expect(pickLanguage(all, 'xx', null, ['de'])).toBe('en')
    expect(pickLanguage(all, 'cz', null, [])).toBe('cs')
  })

  test('the program can name the language in the address', () => {
    expect(givenLanguage({ search: '?lang=cs', hash: '' })).toBe('cs')
    expect(givenLanguage({ search: '', hash: '#code=abc&lang=en-GB' })).toBe('en-GB')
    expect(givenLanguage({ search: '', hash: '#code=abc' })).toBeNull()
  })

  test('plural forms follow the rules of the language', () => {
    expect(plural('en', 'plug.seconds', 1)).toBe('1 second')
    expect(plural('en', 'plug.seconds', 5)).toBe('5 seconds')
  })
})

describe('the Wi-Fi form', () => {
  test('limits the name to 32 bytes', () => {
    expect(ssidError('')).toBe('install.errors.ssidEmpty')
    expect(ssidError('a'.repeat(32))).toBeNull()
    expect(ssidError('a'.repeat(33))).toBe('install.errors.ssidLong')
    expect(ssidError('é'.repeat(17))).toBe('install.errors.ssidLong')
  })

  test('wants 8 to 63 ASCII characters for the password', () => {
    expect(passwordError('a'.repeat(7))).toBe('install.errors.passwordShort')
    expect(passwordError('a'.repeat(8))).toBeNull()
    expect(passwordError('a'.repeat(63))).toBeNull()
    expect(passwordError('a'.repeat(64))).toBe('install.errors.passwordLong')
    expect(passwordError(`a long ${(languages.cs as { language: { name: string } }).language.name}`)).toBe('install.errors.passwordChars')
  })
})

import { createHash } from 'node:crypto'
import { expect, test } from 'vitest'
import { PACKAGE_FILES } from '../../src/core/package'
import type { Source } from '../../src/core/store'
import { checkSet, comparison, droppedFiles, parseSet, readBundle, type Entry } from '../../src/ui/bundle'

type Files = Record<string, string>

const sum = (content: string): string => createHash('sha256').update(content).digest('hex')
const source = (content: string): Source => {
  const data = new TextEncoder().encode(content)
  return { size: data.length, read: async (at, length) => data.slice(at, at + length) }
}
const entries = (files: Files): Entry[] => Object.entries(files).map(([path, content]) => ({ path, source: source(content) }))

const release = (folder: string, versions = ['1.0-a', '1.0-b']): Files => {
  const files = Object.fromEntries(versions.flatMap((version) => PACKAGE_FILES.map((name) => [`${version}/${name}`, `${version} ${name}`])))
  const list = Object.entries(files).map(([path, content]) => `${sum(content)}  ${path}\n`).join('')
  return Object.fromEntries([...Object.entries(files), ['SHA256SUMS', list]].map(([path, content]) => [folder + path, content as string]))
}

const signed = (folder: string, files: Files): Files => {
  const list = Object.entries(files).map(([path, content]) => `${sum(content)}  ./${path.slice(folder.length)}\n`).join('')
  return { ...files, [`${folder}SET.sha256`]: list }
}

const full = (): Files => ({
  ...release('set/release/'),
  'set/approved': 'opendot-ota-approved 1\n',
  'set/opendot-usb-flasher.itb': 'flasher',
  'set/uboot_a.fit': 'copy a',
  'set/uboot_b.fit': 'copy b',
})

const roles = (found: { role: string }[]): string[] => found.map(({ role }) => role).filter((role) => !role.startsWith('package/'))

test('a whole set gives every file its role', async () => {
  const bundle = await readBundle(entries({ ...signed('set/', full()), 'set/notes.txt': 'x' }))
  expect(bundle.problems).toEqual([])
  expect(bundle.versions).toEqual(['1.0-a', '1.0-b'])
  expect(bundle.pair).toBe(true)
  expect(roles(bundle.found)).toEqual(['approved', 'flasher', 'uboot_a', 'uboot_b'])
  expect(bundle.found.filter(({ role }) => role.startsWith('package/'))).toHaveLength(2 * PACKAGE_FILES.length + 1)
  expect(bundle.set?.path).toBe('set/SET.sha256')
  expect(bundle.skipped).toBe(1)
})

test('one U-Boot file is used for both copies', async () => {
  const bundle = await readBundle(entries({ ...release(''), 'uboot.fit': 'one' }))
  expect(bundle.pair).toBe(false)
  expect(roles(bundle.found)).toEqual(['uboot'])
})

test('a folder that is not clear is reported and not guessed', async () => {
  const cases: [Files, RegExp][] = [
    [{ ...release('one/'), ...release('two/') }, /more than one release/],
    [Object.fromEntries(Object.entries(release('')).slice(1)), /not whole/],
    [{ 'uboot_a.fit': 'a' }, /one half/],
    [{ 'x/uboot.fit': 'a', 'y/uboot.fit': 'b' }, /2 times/],
    [{ 'x/approved': 'opendot-ota-approved 1\n', 'y/approved': 'opendot-ota-approved 1\n' }, /2 times/],
    [{ 'SET.sha256': 'not a list\n' }, /cannot be read/],
  ]
  for (const [files, text] of cases) {
    const bundle = await readBundle(entries(files))
    expect(bundle.problems.join(' ')).toMatch(text)
    expect(bundle.found).toEqual([])
  }
})

test('a file that only has the name of the approved list is left alone', async () => {
  const bundle = await readBundle(entries({ approved: 'something else' }))
  expect(bundle.found).toEqual([])
  expect(bundle.skipped).toBe(1)
})

test('the set is accepted only with the value from paper and only when every file matches', async () => {
  const files = signed('set/', full())
  const paper = sum(files['set/SET.sha256'] as string)
  const good = await checkSet(await readBundle(entries(files)), ` ${paper.toUpperCase()} `)
  expect(good.ok).toBe(true)
  expect(good.sums.uboot_a).toBe(sum('copy a'))
  expect(good.sums.uboot_b).toBe(sum('copy b'))

  const wrong = await checkSet(await readBundle(entries(files)), sum('other'))
  expect(wrong).toMatchObject({ ok: false, sums: {} })

  const changed = await checkSet(await readBundle(entries({ ...files, 'set/uboot_b.fit': 'changed' })), paper)
  expect(changed).toMatchObject({ ok: false, sums: {} })
  expect(changed.text).toContain('uboot_b.fit')

  const damaged = { ...files, 'set/approved': 'something else' }
  expect(await checkSet(await readBundle(entries(damaged)), paper)).toMatchObject({ ok: false, sums: {} })
  for (const gone of ['set/uboot_a.fit', 'set/approved', 'set/opendot-usb-flasher.itb', 'set/release/1.0-a/ORIGIN']) {
    const partial = Object.fromEntries(Object.entries(files).filter(([path]) => path !== gone))
    expect(await checkSet(await readBundle(entries(partial)), paper), gone).toMatchObject({ ok: false, sums: {} })
  }

  const outside = await checkSet(await readBundle(entries({ ...Object.fromEntries(Object.entries(files).filter(([path]) => path !== 'set/uboot_a.fit')), 'uboot_a.fit': 'copy a' })), paper)
  expect(outside).toMatchObject({ ok: false, sums: {} })

  expect(await checkSet(await readBundle(entries(full())), paper)).toMatchObject({ ok: false, sums: {} })
})

test('a folder with far too many files is not read', async () => {
  const many = await readBundle(entries(Object.fromEntries(Array.from({ length: 5001 }, (_, i) => [`x/${i}`, 'x']))))
  expect(many.found).toEqual([])
  expect(many.problems.join()).toContain('5000')
  type Root = Parameters<typeof droppedFiles>[0][number]
  let asked = 0
  const file = (): Root => ({ isFile: true, isDirectory: false, fullPath: '/x', file: (give) => give(new File([String(++asked)], 'x')) })
  const folder = (parts: () => Root[]): Root => ({ isFile: false, isDirectory: true, fullPath: '/d', createReader: () => ({ readEntries: (done) => done(parts()) }) })
  const hundred = (one: () => Root): Root[] => Array.from({ length: 100 }, one)
  await expect(droppedFiles([folder(() => hundred(file))])).rejects.toThrow('5000')
  await expect(droppedFiles(Array.from({ length: 5001 }, file))).rejects.toThrow('5000')
  expect(asked).toBe(0)
  let made = 0
  const nested = (): Root => {
    made += 1
    let left = 1
    return folder(() => (left-- > 0 ? hundred(nested) : []))
  }
  await expect(droppedFiles([nested()])).rejects.toThrow('5000')
  expect(made).toBeLessThan(6000)
  expect(await droppedFiles(Array.from({ length: 5000 }, file))).toHaveLength(5000)
})

test('a comparison that is out of date changes nothing', async () => {
  const files = signed('set/', full())
  const paper = sum(files['set/SET.sha256'] as string)
  const bundle = await readBundle(entries(files))
  const late: (() => void)[] = []
  const slow = { ...bundle, all: new Map(bundle.all) }
  const own = slow.all.get('set/approved') as Entry
  slow.all.set('set/approved', { ...own, source: { size: own.source.size, read: async (at, length) => { await new Promise<void>((done) => late.push(done)); return own.source.read(at, length) } } })
  const comparing = comparison()
  const results: string[] = []
  const first = comparing.run(slow, paper, () => results.push('first'))
  await expect.poll(() => late.length).toBe(1)
  comparing.drop()
  late.shift()?.()
  await first
  expect(results).toEqual([])
  const second = comparing.run(slow, paper, () => results.push('second'))
  await comparing.run(bundle, paper, ({ ok }) => results.push(`third ${ok}`))
  await expect.poll(() => late.length).toBe(1)
  late.shift()?.()
  await second
  expect(results).toEqual(['third true'])
  slow.all.set('set/approved', { ...own, source: { size: own.source.size, read: async () => { throw new Error('gone') } } })
  await comparing.run(slow, paper, ({ ok, text, sums }) => results.push(`${ok} ${text} ${Object.keys(sums).length}`))
  expect(results[1]).toMatch(/^false A file of the set could not be read.* 0$/)
})

test('a list of the set with a strange line is refused as a whole', () => {
  const line = `${sum('a')}  ./a\n`
  expect(parseSet(line)?.get('a')).toBe(sum('a'))
  for (const list of ['', `${line}${line}`, `${line}garbage\n`, `${sum('a')}  ../a\n`, `${sum('a')}  /a\n`, `${sum('a')}  x/../../a\n`]) expect(parseSet(list)).toBeNull()
})

test('a dropped folder is read to its end', async () => {
  const leaf = (fullPath: string) => ({ isFile: true, isDirectory: false, fullPath, file: (done: (file: File) => void) => done(new File([fullPath], 'x')) })
  const folder = (fullPath: string, parts: unknown[][]) => ({
    isFile: false,
    isDirectory: true,
    fullPath,
    createReader: () => {
      const rest = [...parts, []]
      return { readEntries: (done: (list: never[]) => void) => done(rest.shift() as never[]) }
    },
  })
  const files = await droppedFiles([folder('/top', [[leaf('/top/a')], [folder('/top/in', [[leaf('/top/in/b')]]), leaf('/top/c')]])] as never)
  expect(files.map(({ path }) => path).sort()).toEqual(['top/a', 'top/c', 'top/in/b'])
})

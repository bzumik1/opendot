import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { sha } from '../src/core/bytes'
import type { VerifiedBackup } from '../src/core/identify'
import type { Manifest } from '../src/core/journal'
import { plan, type Plan } from '../src/core/plan'

const GENERATOR = fileURLToPath(new URL('../../tools/nand-checks/test_nand_dump_compare.py', import.meta.url))
const DEVICE = fileURLToPath(new URL('./device.py', import.meta.url))
const CHUNK = 1 << 20

const PREPARE = String.raw`
import contextlib, hashlib, importlib.util, io, json, os, struct, sys
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("generator", sys.argv[1])
T = importlib.util.module_from_spec(spec)
spec.loader.exec_module(T)
root = sys.argv[2]
TWO = T.TWO

def table(row, changes):
    def change(c):
        for lnum in range(2):
            c.new.block("table", lnum).data[:] = T.table_bytes({row: changes})
    return change

def patched(lnums, row, at, value):
    def change(c):
        for lnum in lnums:
            data = c.new.block("table", lnum).data
            start = row * 172
            data[start + at] = value
            data[start + 168:start + 172] = struct.pack(">I", T.crc(bytes(data[start:start + 168])))
    return change

def flip(name, lnum, at=5):
    def change(c):
        c.new.block(name, lnum).data[at] ^= 1
    return change

def both(*changes):
    def change(c):
        for one in changes:
            one(c)
    return change

def low(mtds):
    def change(c):
        for mtd in mtds:
            c.new.low[mtd][9] ^= 1
    return change

def partitions(c):
    T.tool.PARTITIONS = T.tool.PARTITIONS[:7] + (("ubi1", T.tool.PARTITIONS[7][1]),)

def torn(name):
    return lambda c: c.new.block(name).vid.update(copy=1, crc=1)

def ecc(name):
    return lambda c: c.new.ecc.__setitem__(7, [c.new.where(name) * T.PEB + T.PAGE])

def newer(c):
    c.new.add(T.IDS["tee1"], 0, b"\x55" * T.LEB, copy_flag=1, crc=1)

def older(c):
    c.new.add(T.IDS["misc"], 0, b"\x55" * T.LEB, sqnum=1)

def extra_volume(c):
    for lnum in range(2):
        data = bytearray(T.table_bytes())
        row = struct.pack(">3IBBH", 1, 1, 0, 1, 0, 1) + b"x"
        row = row.ljust(168, b"\0")
        data[40 * 172:41 * 172] = row + struct.pack(">I", T.crc(row))
        c.new.block("table", lnum).data[:] = data

def record(name, value, size=None):
    return name.ljust(16, b"\0") + struct.pack("<I", len(value) if size is None else size) + bytes(8) + value

def records(*held, magic=b"beefdeed2.1"):
    return (magic.ljust(16, b"\0") + b"".join(held)).ljust(T.LEB, b"\0")

def idme(name=b"mac_addr", value=b"020000000001", magic=b"beefdeed2.1"):
    return records(record(name, value), magic=magic)

def identity(data):
    def change(c):
        c.new.block("idme_nand").data[:] = data
    return change

def rollback_both(c):
    for name in ("tee1", "tee2"):
        c.fill(name, T.fit(struct.pack(">I", 3)))
    for lnum in (1, 2):
        c.new.block("tee2", lnum).data[:] = c.new.block("tee1", lnum).data
    T.tool.KNOWN["tee1"] = c.volume("tee1")

def shorter_twin(c):
    c.new.block("tee1", 2).data[:] = b"\xff" * T.LEB
    c.new.erase(c.new.where("tee2", 2))
    patched((0, 1), 3, 3, 2)(c)

def prepared(c):
    c.setUp()
    identity(idme())(c)
    for lnum in (1, 2):
        c.new.block("tee2", lnum).data[:] = c.new.block("tee1", lnum).data
`

const RUN = String.raw`
out = []
for name, change in cases:
    c = T.Identify("test_known_unit")
    prepared(c)
    change(c)
    folder = c.new.write(os.path.join(root, name))
    stdout, stderr = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        code = T.tool.main(["identify", folder])
    lines = [line for line in stdout.getvalue().splitlines() if line.startswith(("FAIL ", "NOTE "))]
    out.append(dict(
        name=name, code=code, ok=[line.startswith("NOTE ") for line in lines],
        partitions=[dict(name=n, bytes=s) for n, s in T.tool.PARTITIONS],
        bl2=T.tool.BL2_PREFIX,
        known=T.tool.KNOWN,
        idme="" if name == "unmapped" else hashlib.sha256(bytes(c.new.block("idme_nand").data)).hexdigest(),
    ))
    c.tearDown()

print(json.dumps(dict(pages=T.PAGES, volumes=T.SMALL, cases=out)))
`

export interface Case {
  name: string
  code: number
  ok: boolean[]
  partitions: Plan['known']['partitions']
  bl2: string
  known: Record<'tee1' | 'scp_a' | 'mcupm_a', string>
  idme: string
}

export interface Made {
  pages: number
  volumes: [string, number][]
  cases: Case[]
}

export interface Echo extends VerifiedBackup {
  rules: Plan
  pieces: Map<string, Uint8Array>
}

export const temporary = (): string => mkdtempSync(join(tmpdir(), 'synthetic-echo-'))
export const discard = (root: string): void => rmSync(root, { recursive: true, force: true })

const python = (script: string, args: string[]): string =>
  execFileSync('python3', ['-I', '-B', '-c', script, ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] })

export const generate = (root: string, cases: string): Made =>
  JSON.parse(python(`${PREPARE}\ncases = [\n${cases}\n]\n${RUN}`, [GENERATOR, root])) as Made

export const shippedByPython = (): Record<string, unknown> => {
  const script = String.raw`
import importlib.util, json, os, sys
sys.dont_write_bytecode = True
path = os.path.join(os.path.dirname(sys.argv[1]), "nand-dump-compare.py")
spec = importlib.util.spec_from_file_location("tool", path)
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)
print(json.dumps(dict(partitions=tool.PARTITIONS, bl2=tool.BL2_PREFIX, known=tool.KNOWN, volumes=tool.VOLUMES,
                      rollback=tool.ROLLBACK_WANTED)))
`
  return JSON.parse(python(script, [GENERATOR])) as Record<string, unknown>
}

const echo = (rules: Plan, mtds: Manifest['mtds'], raws: Uint8Array[], ecc: number[][]): Echo => {
  const { page, oob, nandChunk } = rules.limits
  const step = (nandChunk / page) * (page + oob)
  const pieces = new Map<string, Uint8Array>()
  const manifest: Manifest = { version: 1, mtds, parts: [], complete: true }
  raws.forEach((raw, mtd) => {
    for (let index = 0; index * step < raw.length; index++) {
      const data = new Uint8Array(raw.subarray(index * step, (index + 1) * step))
      const length = (data.length / (page + oob)) * page
      pieces.set(`${mtd}/${index}`, data)
      manifest.parts.push({ mtd, index, offset: index * nandChunk, length, bytes: data.length, sha256: sha(data), ecc: index === 0 ? (ecc[mtd] ?? []) : [], boot: 'boot' })
    }
  })
  return { rules, manifest, pieces, piece: async (mtd, index) => pieces.get(`${mtd}/${index}`) as Uint8Array }
}

const rulesFor = (made: Made, one: Case): Plan => {
  const rules = structuredClone(plan)
  rules.limits.peb = made.pages * rules.limits.page
  rules.limits.leb = rules.limits.peb - rules.limits.page
  rules.limits.nandChunk = CHUNK
  rules.volumes = made.volumes.map(([name, lebs], id) => ({ name, id, lebs }))
  rules.known = {
    partitions: structuredClone(one.partitions),
    bl2Prefix: one.bl2,
    firmware: { tee: one.known.tee1, scp: one.known.scp_a, mcupm: one.known.mcupm_a },
  }
  return rules
}

export const dumped = (root: string, made: Made, one: Case): Echo => {
  const folder = join(root, one.name)
  const listed = JSON.parse(readFileSync(join(folder, 'manifest.json'), 'utf8')) as {
    partitions: { mtd: number; size: number; erase: number; write: number; oob: number }[]
    pieces: Record<string, { ecc: number[] }[]>
  }
  const mtds = listed.partitions.map(({ mtd, size, erase, write, oob }) => ({ index: mtd, size, erase, write, oob, name: `p${mtd}` }))
  return echo(
    rulesFor(made, one),
    mtds,
    mtds.map(({ index }) => readFileSync(join(folder, `mtd${index}.bin`))),
    mtds.map(({ index }) => listed.pieces[index]?.[0]?.ecc ?? []),
  )
}

export const factoryUnit = (fault?: string): { echo: Echo; unit: string } => {
  const root = temporary()
  try {
    const base = join(root, 'device')
    execFileSync('python3', ['-I', '-B', DEVICE, 'factory', base, ...(fault ? [fault] : [])], { stdio: 'pipe' })
    const rules = JSON.parse(readFileSync(join(base, 'plan.json'), 'utf8')) as Plan
    const numbers = Array.from({ length: rules.device.mtdCount }, (_, mtd) => mtd)
    const mtds = numbers.map((mtd) => {
      const value = (name: string): string => readFileSync(join(base, `root/sys/class/mtd/mtd${mtd}/${name}`), 'utf8').trim()
      return {
        index: mtd,
        size: Number(value('size')),
        erase: Number(value('erasesize')),
        write: Number(value('writesize')),
        oob: Number(value('oobsize')),
        name: value('name'),
      }
    })
    return {
      echo: echo(rules, mtds, numbers.map((mtd) => readFileSync(join(base, `root/dev/mtd${mtd}`))), []),
      unit: sha(readFileSync(join(base, 'vol/idme_nand'))),
    }
  } finally {
    discard(root)
  }
}

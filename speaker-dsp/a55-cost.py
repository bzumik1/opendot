#!/usr/bin/env python3
import re
import subprocess
import sys

BLOCK_FRAMES = 960
CLOCK_HZ = 1.0e9
DIVIDER_CYCLES = 19
REGISTER = re.compile(r"\b(?:([xw])(\d+|zr)|([bhsdqv])(\d+))\b")
RANGE = re.compile(r"\bv(\d+)\.\w+-v(\d+)\.\w+")
GROUP = re.compile(r"\{[^}]*\}")
STRUCTURE = re.compile(r"(?:ld|st)([1-4])(r?)$")
WIDE = re.compile(r"\bq\d+|\.(?:2d|4s|8h|16b)")
LANE = re.compile(r"^(?:\{[^}]*\}|v\d+\.\w+)\[")
BRANCH = re.compile(r"(?:b|b\..*|bl|blr|br|cbn?z|tbn?z|ret)$")
LISTED = re.compile(r"^\s*([0-9a-f]+):\t(\S+)\s*([^/]*)")
START = re.compile(r"^0x([0-9a-f]+):")
TRACE = re.compile(r"^Trace \d+: \S+ \[[0-9a-f]+/([0-9a-f]+)/")
NO_RESULT = ("st", "cmp", "cmn", "tst", "fcmp", "ccmp", "fccmp", "nop", "dmb", "svc", "prfm")
KEEPS_REST = ("movk", "fmla", "fmls", "mla", "mls", "bfi", "bfx", "bfm", "bsl", "bit", "bif", "sli", "sri", "tbx")
SETS_FLAGS = ("cmp", "cmn", "tst", "fcmp", "ccmp", "fccmp", "adds", "subs", "ands", "negs", "bics", "adcs", "sbcs")
READS_FLAGS = ("b.", "csel", "cset", "csinc", "csinv", "csneg", "cinc", "cinv", "cneg", "fcsel", "ccmp", "fccmp", "adc", "sbc")


def structure_cycles(name, operands):
    elements, replicated = STRUCTURE.match(name).groups()
    group = GROUP.match(operands)[0]
    count = len(registers(group))
    if replicated or LANE.match(operands):
        return 1 if elements == "1" else 2
    if name.startswith("ld"):
        return count * (2 if WIDE.search(group) else 1)
    if elements == "1":
        return (1, 1, 2, 4)[count - 1]
    return 2 if elements == "2" and not WIDE.search(group) else 4


def cost(name, operands):
    if name.startswith(("fdiv", "fsqrt")):
        return 22, 1
    if name.startswith(("sdiv", "udiv")):
        return 8, 8
    if STRUCTURE.match(name):
        cycles = structure_cycles(name, operands)
        return 3 + cycles, cycles
    if name.startswith("ld"):
        cycles = (2 if name.startswith(("ldp", "ldnp")) else 1) * (2 if WIDE.search(operands) else 1)
        return 3 + cycles, cycles
    if name.startswith("stp") or BRANCH.match(name):
        return 1, 2
    if name.startswith(("mul", "madd", "msub", "smul", "umul", "smadd", "umadd", "mneg")):
        return 4, 1
    if re.search(r"\b[bhsdqv]\d+", operands):
        return 4, 1
    return 1, 1


def registers(text):
    found = [f"v{number}" for first, last in RANGE.findall(text) for number in range(int(first), int(last) + 1)]
    for general, number, _, vector in REGISTER.findall(RANGE.sub("", text)):
        if general and number != "zr":
            found.append("x" + number)
        elif vector:
            found.append("v" + vector)
    return found


def split(name, operands):
    if group := GROUP.match(operands):
        return operands[: group.end()], operands[group.end() :]
    first = 2 if name.startswith(("ldp", "ldnp")) else 1
    parts = operands.split(",")
    return ",".join(parts[:first]), ",".join(parts[first:])


def decode(name, operands):
    used = registers(operands)
    results = []
    if not name.startswith(NO_RESULT) and not BRANCH.match(name):
        written, read = split(name, operands)
        results = registers(written)
        if not name.startswith(KEEPS_REST) and not LANE.match(operands):
            used = registers(read)
    if name.startswith(SETS_FLAGS):
        results.append("flags")
    if name.startswith(READS_FLAGS):
        used.append("flags")
    divides = DIVIDER_CYCLES if name.startswith(("fdiv", "fsqrt")) else 0
    return tuple(results), tuple(used), divides, *cost(name, operands)


def listing(path):
    with open(path) as lines:
        return {int(step[1], 16): decode(step[2], step[3].strip()) for step in map(LISTED.match, lines) if step}


def run(command, steps):
    process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    blocks = {}
    address = first = 0
    ready = {}
    now = instructions = divider = 0
    for line in process.stderr:
        if (trace := TRACE.match(line)):
            for results, used, divides, latency, issue in blocks[int(trace[1], 16)]:
                start = max([now, *(ready.get(register, 0) for register in used)])
                if divides:
                    start = max(start, divider)
                    divider = start + divides
                for register in results:
                    ready[register] = start + latency
                now = start + issue
                instructions += 1
        elif (start := START.match(line)):
            address = first = int(start[1], 16)
            blocks[first] = []
        elif line.startswith("OBJD-T:"):
            size = len(line.split()[1]) // 2
            if first in steps:
                missing = [at for at in range(address, address + size, 4) if at not in steps]
                if missing:
                    sys.exit(f"the disassembly lacks {missing[0]:#x}")
                blocks[first] += [steps[at] for at in range(address, address + size, 4)]
            address += size
    if process.wait() != 0:
        sys.exit("the benchmark failed under QEMU")
    return instructions, now


def main():
    if len(sys.argv) != 4:
        sys.exit("a55-cost.py QEMU_AARCH64 BENCH DISASSEMBLY")
    steps = listing(sys.argv[3])
    print("profile rate channels instructions/frame cycles/frame Mcycles/s %_of_1_GHz")
    for profile in ("flat", "full"):
        for rate in (48000, 96000):
            for channels in (1, 2):
                command = [sys.argv[1], "-d", "in_asm,exec,nochain", sys.argv[2], profile, str(rate), str(channels)]
                fewer, more = (run([*command, count], steps) for count in ("4", "6"))
                frames = 2 * BLOCK_FRAMES
                instructions, cycles = ((b - a) / frames for a, b in zip(fewer, more))
                load = cycles * rate
                print(profile, rate, channels, f"{instructions:.0f} {cycles:.0f} {load / 1e6:.1f} {load / CLOCK_HZ * 100:.2f}", flush=True)


if __name__ == "__main__":
    main()

import argparse
import os
import re
import sys

INPUT = "/dev/input/event0"
SOURCES = {"quiet": "events-once", "presses": "events-presses"}
FOOTER = "opens=1 failures=0"
NAME = "gpio-keys"
READINGS = "[Unknown]"
FIRST_STATUS = "verifying"
STATUS = "polarity-unverified"
CHANGED = "changed"
SAMPLES = {"quiet": 50, "presses": 300}
INTERVAL_MS = 100
LIFETIME = {"quiet": 20, "presses": 50}
GROUPS = 2
HEAD_STABLE = 5
TAIL_STABLE = 3
MAX_BYTES = 1 << 20
MAX_SHOWN = 20
KERNEL_ALERT = re.compile(
    r"i2c|cpld|gpio[-_]keys|failed to get gpio state|failed to clear irq|watchdog|"
    r"hung.task|blocked for more than|oops|panic|warning:|bug:|call trace|out of memory|oom-kill",
    re.IGNORECASE,
)
BASELINE_FAULT = re.compile(r"failed to clear irq|failed to get gpio state", re.IGNORECASE)
IRQ_FAULT = re.compile(
    r"\birq -?[0-9]+: nobody cared\b|"
    r"\birq event -?[0-9]+: bogus return value [0-9a-f]+\b|"
    r"\bdisabling irq #-?[0-9]+\b",
    re.IGNORECASE,
)
NUMBER = r"(0|[1-9][0-9]*)"
EDGE = re.compile(rf"edge sample={NUMBER} raw=([01]) age_us={NUMBER}")
SAMPLE = re.compile(rf"sample={NUMBER} readings=(\[[^\]]*\]) raw=(\S+) status=(\S+) name=(.*)")
SUPERVISOR_START = re.compile(
    r"bench-supervise: child ([1-9][0-9]*) of supervisor [1-9][0-9]*, lifetime ([0-9]+) s, then TERM, KILL after 5 s"
)
SUPERVISOR_END = re.compile(r"bench-supervise: child ([1-9][0-9]*) reaped: exit status: 0")


def header(mode):
    schedule = f" samples={SAMPLES[mode]} interval_ms={INTERVAL_MS}" if mode == "presses" else ""
    return f"input={INPUT} polarity=unverified source={SOURCES[mode]} state=kernel-cache{schedule}"


def shown(line):
    return repr(line if len(line) <= 80 else line[:80] + "...")


def read_text(path, errors, what):
    try:
        with open(path, "rb") as handle:
            data = handle.read(MAX_BYTES + 1)
    except OSError as error:
        errors.append(f"cannot read {what} {path}: {error.strerror}")
        return None
    if len(data) > MAX_BYTES:
        errors.append(f"{what} is longer than {MAX_BYTES} bytes")
        return None
    try:
        return data.decode("ascii")
    except UnicodeDecodeError:
        errors.append(f"{what} holds bytes that are not ASCII")
        return None


def allowed_statuses(mode, first):
    if first:
        return [FIRST_STATUS]
    return [STATUS, CHANGED] if mode == "presses" else [STATUS]


def parse(mode, lines, errors):
    samples = []
    pending = []
    footer = False
    for number, line in enumerate(lines[1:], 2):
        if footer:
            errors.append(f"line {number}: text after the final line: {shown(line)}")
            continue
        if line == FOOTER:
            footer = True
            continue
        found = EDGE.fullmatch(line)
        if found:
            pending.append((number, int(found[1]), int(found[2])))
            continue
        found = SAMPLE.fullmatch(line)
        if not found:
            errors.append(f"line {number}: not a line of micprobe mute --source {SOURCES[mode]}: {shown(line)}")
            continue
        index = int(found[1])
        raw = int(found[3]) if found[3] in ("0", "1") else -1
        if raw < 0:
            errors.append(f"line {number}: raw {found[3]} with status {found[4]}, expected 0 or 1")
        if index != len(samples):
            errors.append(f"line {number}: sample {index}, expected {len(samples)}")
        if found[2] != READINGS:
            errors.append(f"line {number}: readings {found[2]}, expected {READINGS}")
        expected = allowed_statuses(mode, not samples)
        if found[4] not in expected:
            errors.append(f"line {number}: status {found[4]}, expected {' or '.join(expected)}")
        if found[5] != NAME:
            errors.append(f"line {number}: name {shown(found[5])}, expected {NAME}")
        edges = []
        for edge_number, edge_sample, edge_raw in pending:
            if edge_sample != index:
                errors.append(f"line {edge_number}: edge of sample {edge_sample} before the line of sample {index}")
            edges.append(edge_raw)
        pending = []
        samples.append((index, raw, edges, found[4]))
    if not footer:
        errors.append(f"the final line {FOOTER} is missing")
    if pending:
        errors.append(f"line {pending[0][0]}: edge after the last sample")
    return samples


def levels(samples, errors):
    flips = []
    if not samples:
        return flips
    level = samples[0][1]
    for index, raw, edges, _ in samples:
        for edge in edges:
            if edge == level:
                errors.append(f"sample {index}: edge to raw {edge} while the level was already {level}")
            level = edge
            flips.append((index, edge))
        if raw != level:
            errors.append(f"sample {index}: raw {raw}, but the edges leave the level at {level}")
    return flips


def judge_quiet(samples, flips, errors):
    first = samples[0][1]
    if flips:
        errors.append(f"{len(flips)} edges, quiet allows none")
    if any(raw != first for _, raw, _, _ in samples):
        errors.append("the raw value changes")
    return f"{len(samples)} samples, raw {first} constant, no edges"


def groups_of(samples):
    groups = []
    for position, sample in enumerate(samples):
        if sample[3] != CHANGED:
            continue
        if groups and groups[-1][-1] == position - 1:
            groups[-1].append(position)
        else:
            groups.append([position])
    return groups


def edges_in(samples, group):
    return [(samples[position][0], edge) for position in group for edge in samples[position][2]]


def judge_presses(samples, errors):
    first = samples[0][1]
    groups = groups_of(samples)
    for index, _, edges, status in samples:
        if edges and status != CHANGED:
            errors.append(f"sample {index}: {len(edges)} edges outside a changed sample")
    if len(groups) != GROUPS:
        errors.append(f"{len(groups)} groups of changed samples, presses needs exactly {GROUPS}")
    found = [edges_in(samples, group) for group in groups]
    for number, (group, edges) in enumerate(zip(groups, found), 1):
        if len(edges) != 1:
            errors.append(
                f"group {number}, samples {samples[group[0]][0]} to {samples[group[-1]][0]},"
                f" has {len(edges)} edges, exactly 1 is needed"
            )
    summary = f"{len(samples)} samples, {len(groups)} groups of changed samples"
    if not groups:
        return summary
    if groups[0][0] < HEAD_STABLE:
        errors.append(
            f"the first changed sample is {samples[groups[0][0]][0]},"
            f" at least {HEAD_STABLE} stable samples must come first"
        )
    after = len(samples) - 1 - groups[-1][-1]
    if after < TAIL_STABLE:
        errors.append(f"only {after} stable samples after the last changed sample, at least {TAIL_STABLE} are needed")
    if samples[-1][1] != first:
        errors.append(f"the final raw is {samples[-1][1]}, expected {first}")
    if len(groups) != GROUPS or any(len(edges) != 1 for edges in found):
        return summary
    (first_at, first_raw), (second_at, second_raw) = (edges[0] for edges in found)
    return (
        f"{summary} with one edge each: to raw {first_raw} in sample {first_at}"
        f" and to raw {second_raw} in sample {second_at}, {after} stable samples after the last group"
    )


def judge(mode, samples, flips, errors):
    if not samples:
        return "no samples"
    if mode == "quiet":
        return judge_quiet(samples, flips, errors)
    return judge_presses(samples, errors)


def supervisor(mode, text, errors):
    lines = text.split("\n")
    if lines.pop() != "" or len(lines) != 2:
        errors.append("the supervisor's stderr is not exactly two lines")
        return
    start = SUPERVISOR_START.fullmatch(lines[0])
    end = SUPERVISOR_END.fullmatch(lines[1])
    if not start:
        errors.append(f"supervisor start line: {shown(lines[0])}")
    elif int(start[2]) != LIFETIME[mode]:
        errors.append(f"the supervisor ran with a lifetime of {start[2]} s, expected {LIFETIME[mode]} s")
    if not end:
        errors.append(f"supervisor end line: {shown(lines[1])}")
    elif start and start[1] != end[1]:
        errors.append("the supervisor reaped another child than it started")


def check(mode, text, exit_code, stderr=None):
    errors = []
    if exit_code != 0:
        errors.append(f"exit status {exit_code}, 0 is required (124 is the supervisor's deadline)")
    if not text.endswith("\n"):
        errors.append("the log does not end with a newline")
    lines = text.split("\n")
    if lines[-1] == "":
        lines.pop()
    if not lines or lines[0] != header(mode):
        errors.append(f"the first line is {shown(lines[0] if lines else '')}, expected {header(mode)}")
    summary = None
    if lines:
        samples = parse(mode, lines, errors)
        if len(samples) != SAMPLES[mode]:
            errors.append(f"{len(samples)} samples, {mode} needs {SAMPLES[mode]}")
        summary = judge(mode, samples, levels(samples, errors), errors)
    if stderr is not None:
        supervisor(mode, stderr, errors)
    return errors, summary


def check_kernel(paths, errors):
    before = read_text(paths[0], errors, "kernel baseline")
    after = read_text(paths[1], errors, "kernel log after the probe")
    if before is None or after is None:
        return
    try:
        if os.path.samefile(*paths):
            errors.append("kernel snapshots must be separate files")
            return
    except OSError:
        errors.append("cannot verify the kernel snapshot files")
        return
    if not before.strip() or not before.endswith("\n") or not after.endswith("\n") or not after.startswith(before):
        errors.append("missing, incomplete or rotated kernel log baseline")
        return
    if BASELINE_FAULT.search(before) or IRQ_FAULT.search(before):
        errors.append("kernel baseline already contains an interrupt or GPIO read failure")
    for number, line in enumerate(after[len(before):].splitlines(), 1):
        if KERNEL_ALERT.search(line) or IRQ_FAULT.search(line):
            errors.append(f"new kernel message requires investigation at delta line {number}")


def main(argv):
    parser = argparse.ArgumentParser(
        description="Checks the output of micprobe mute from bench-supervise built with bench_mute:"
        " quiet is --source events-once, presses is --source events-presses"
    )
    parser.add_argument("mode", choices=sorted(SAMPLES))
    parser.add_argument("log")
    parser.add_argument("--exit-code", type=int, required=True)
    parser.add_argument("--stderr")
    parser.add_argument("--kernel", nargs=2, metavar=("BEFORE", "AFTER"))
    args = parser.parse_args(argv)
    errors = []
    if args.kernel:
        check_kernel(args.kernel, errors)
    elif args.stderr is not None:
        errors.append("a supervised run needs --kernel BEFORE AFTER")
    text = read_text(args.log, errors, "the log")
    stderr = read_text(args.stderr, errors, "the stderr file") if args.stderr is not None else None
    summary = None
    if text is not None and (stderr is not None or not args.stderr):
        found, summary = check(args.mode, text, args.exit_code, stderr)
        errors += found
    if errors:
        for error in errors[:MAX_SHOWN]:
            print(f"FAIL: {error}")
        if len(errors) > MAX_SHOWN:
            print(f"FAIL: and {len(errors) - MAX_SHOWN} more")
        return 1
    print(f"PASS: {args.mode}: {summary}")
    if args.stderr is None:
        print("probe output only, supervisor unchecked")
    if not args.kernel:
        print("kernel log unchecked")
    print("raw levels only: this says nothing about which level is muted")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

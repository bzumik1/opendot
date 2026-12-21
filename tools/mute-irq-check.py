import re
import sys
from typing import NamedTuple

LIMIT = (1 << 64) - 1


class Snapshot(NamedTuple):
    generation: int
    begin_ns: int
    end_ns: int
    valid: int
    button: int
    delta: int
    ok: int
    button_count: int
    delta_count: int
    faults: int


LINE = re.compile(
    rb"v1" + b"".join(b" " + key.encode() + rb"=(0|[1-9][0-9]{0,19})" for key in Snapshot._fields) + rb"\n"
)


def parse(line):
    match = LINE.fullmatch(line)
    if not match:
        raise ValueError("format")
    s = Snapshot(*map(int, match.groups()))
    if max(s) >= LIMIT:
        raise ValueError("range-or-saturation")
    if s.faults:
        raise ValueError("irq-fault")
    if not s.generation:
        if any(s):
            raise ValueError("initial-state")
        return s
    if s.valid != 1 or s.ok != 1 or s.button > 1 or s.delta > 1:
        raise ValueError("window-status")
    if s.begin_ns > s.end_ns:
        raise ValueError("clock")
    for count, bit in ((s.button_count, s.button), (s.delta_count, s.delta)):
        if not bit <= count < s.generation + bit:
            raise ValueError("counter")
    return s


def compare(first, last):
    windows = last.generation - first.generation
    if not windows:
        if last != first:
            raise ValueError("changed-without-window")
        return "unchanged"
    if windows < 0 or last.begin_ns < first.end_ns:
        raise ValueError("order")
    button = last.button_count - first.button_count
    delta = last.delta_count - first.delta_count
    for change, bit in ((button, last.button), (delta, last.delta)):
        if not bit <= change < windows + bit:
            raise ValueError("counter-change")
    return f"activity windows={windows} button_observations={button} delta_observations={delta}"


def main(stream):
    try:
        first = parse(stream.readline(512))
        last = parse(stream.readline(512))
        if stream.read(1):
            raise ValueError("extra-data")
        result = compare(first, last)
    except (ValueError, OSError) as exc:
        print("invalid", str(exc) if isinstance(exc, ValueError) else "input-error")
        return 2
    print(result)
    return 0 if result == "unchanged" else 1


if __name__ == "__main__":
    sys.exit(main(sys.stdin.buffer))

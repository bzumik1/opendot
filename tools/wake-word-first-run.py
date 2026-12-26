#!/usr/bin/env python3
import argparse
import csv
import hashlib
import io
import math
import random
import re
import sys

DEVICES = {"opendot": "Okay Nabu", "alexa": "Alexa"}
CONDITIONS = {
    "near": "1 m, quiet room",
    "far": "3 m, quiet room",
    "noise": "3 m, television from the loudspeaker",
    "breath": "2 m, quiet room, no pause before the command",
}
FIELDS = [
    "number",
    "person",
    "language",
    "left",
    "condition",
    "device",
    "say",
    "answer",
    "woke",
    "right",
    "note",
]
SOAK = ["device", "hours", "accepts", "unclear"]
FILLED = ("language", "woke", "right", "note")
PLANNED = [field for field in FIELDS if field not in FILLED]
FIRST = "Czech"
MARGIN = 0.02
DRAWS = 10_000
PEOPLE = 20
REPEATS = 6
HOURS = 336
HOUR = 3_600_000
BROKEN = (None, "the log is broken here")
LINE = re.compile(r"(\S+ +\d+ [\d:]{8}) (?:\S+ ){0,2}opendot-agent(?:\[\d+\])?: (.*)")
EVENTS = [
    (name, re.compile(pattern))
    for name, pattern in (
        ("start", r"wake: listening"),
        ("stop", r"wake: not listening, armed for (\d+) ms"),
        ("run", r"wake: run (\d+)"),
        ("blue", r"voice: run (\d+) blue written after .*"),
        ("refused", r"wake: heard .*, refused, .*"),
        ("hole", re.escape(BROKEN[1])),
        ("life", r"supervisor: (?:starting|agent exited|stopped)\b.*|wake: (?:on, .*|off)"),
    )
]


def plan(people, repeats, seed):
    draw = random.Random(seed)
    rows = []
    lefts = [list(DEVICES)[i % 2] for i in range(people)]
    draw.shuffle(lefts)
    for person in range(people):
        halves = [lefts[person], *(d for d in DEVICES if d != lefts[person])]
        for half, left in enumerate(halves):
            conditions = list(CONDITIONS)
            draw.shuffle(conditions)
            for condition in conditions:
                count = repeats // 2 + (repeats % 2 if half == 0 else 0)
                block = [device for device in DEVICES for _ in range(count)]
                draw.shuffle(block)
                for device in block:
                    a, b = draw.randint(11, 89), draw.randint(11, 89)
                    pause = " " if condition == "breath" else " … "
                    rows.append(
                        {
                            "number": len(rows) + 1,
                            "person": f"P{person + 1:02}",
                            "language": "",
                            "left": left,
                            "condition": condition,
                            "device": device,
                            "say": f"{DEVICES[device]}{pause}what is {a} plus {b}?",
                            "answer": a + b,
                            "woke": "",
                            "right": "",
                            "note": "",
                        }
                    )
    return rows


def written(rows):
    text = io.StringIO()
    writer = csv.DictWriter(text, FIELDS)
    writer.writeheader()
    writer.writerows(rows)
    return text.getvalue()


def digest(people, repeats, hours, seed, text):
    return hashlib.sha256(f"{people} {repeats} {hours} {seed}\n{text}".encode()).hexdigest()


def poisson(k, mean):
    return math.fsum(math.exp(i * math.log(mean) - mean - math.lgamma(i + 1)) for i in range(k + 1))


def limit(k, tail):
    low, high = 0.0, 10.0 * k + 20
    for _ in range(100):
        middle = (low + high) / 2
        if poisson(k, middle) > tail:
            low = middle
        else:
            high = middle
    return high


def rates(accepts, hours, tail=0.05):
    lower = 0.0 if accepts == 0 else limit(accepts - 1, 1 - tail)
    return lower / hours, accepts / hours, limit(accepts, tail) / hours


def flag(row, name):
    if row[name] not in ("0", "1"):
        raise SystemExit(f"trial {row['number']}: {name} must be 0 or 1, not {row[name]!r}")
    return int(row[name])


def table(path, fields):
    with open(path, newline="") as file:
        header, *rows = [row for row in csv.reader(file) if row] or [None]
    if header != fields:
        raise SystemExit(f"{path}: the first line must be exactly {','.join(fields)}")
    if any(len(row) != len(fields) for row in rows):
        raise SystemExit(f"{path}: a line does not have {len(fields)} columns")
    return [dict(zip(fields, row)) for row in rows]


def sheet(path):
    rows = table(path, FIELDS)
    numbers = [row["number"] for row in rows]
    if len(set(numbers)) != len(numbers):
        raise SystemExit(f"{path}: a trial number appears twice")
    return rows


def trials(planned, rows):
    expected = {str(row["number"]): row for row in planned}
    languages, found = {}, []
    for row in rows:
        number = row["number"]
        if number not in expected:
            raise SystemExit(f"trial {number}: not in the plan")
        for field in PLANNED:
            if row[field] != str(expected[number][field]):
                raise SystemExit(f"trial {number}: {field} is not the planned one")
        left_out = row["woke"] == row["right"] == ""
        if left_out and row["language"] == "":
            continue
        if languages.setdefault(row["person"], row["language"]) != row["language"]:
            raise SystemExit(f"trial {number}: {row['person']} has two first languages")
        if left_out:
            continue
        row = row | {"missed": 1 - flag(row, "woke"), "failed": 1 - flag(row, "right")}
        if row["missed"] and not row["failed"]:
            raise SystemExit(f"trial {number}: a right answer without a reaction")
        found.append(row)
    return found, len(planned) - len(found)


def mean(values):
    return sum(values) / len(values)


def paired(rows):
    tried = {(row["person"], row["device"]) for row in rows}
    return [row for row in rows if all((row["person"], device) in tried for device in DEVICES)]


def people(rows, measure):
    table = {}
    for row in rows:
        table.setdefault(row["person"], {device: [] for device in DEVICES})[row["device"]].append(row[measure])
    return [tuple(mean(devices[device]) for device in DEVICES) for _, devices in sorted(table.items())]


def bootstrap(pairs, seed):
    draw = random.Random(seed)
    differences = [own - other for own, other in pairs]
    drawn = sorted(mean(draw.choices(differences, k=len(pairs))) for _ in range(DRAWS))
    return (
        mean(differences),
        drawn[int(DRAWS * 0.025)],
        drawn[int(DRAWS * 0.95)],
        drawn[int(DRAWS * 0.975)],
    )


def soak(path):
    rows = table(path, SOAK)
    if sorted(row["device"] for row in rows) != sorted(DEVICES):
        raise SystemExit(f"{path}: one line per device is needed")
    found = {row["device"]: (int(row["accepts"]), float(row["hours"]), int(row["unclear"])) for row in rows}
    for device, (accepts, hours, unclear) in found.items():
        if min(accepts, unclear) < 0 or not 0 < hours < math.inf:
            raise SystemExit(f"{device}: impossible soak")
    return found


def gaps(rows, missing, soaked, repeats, hours):
    found = []
    if repeats < REPEATS:
        found.append(f"{repeats} of at least {REPEATS} repeats")
    languages = {row["person"]: row["language"] for row in rows}
    if len(languages) < PEOPLE:
        found.append(f"{len(languages)} of at least {PEOPLE} people")
    if blank := list(languages.values()).count(""):
        found.append(f"{blank} people without a first language")
    if 2 * list(languages.values()).count(FIRST) < len(languages):
        found.append(f"less than half of the people have {FIRST} as their first language")
    if absent := sorted(set(CONDITIONS) - {row["condition"] for row in rows}):
        found.append(f"no trial of {', '.join(absent)}")
    if missing:
        found.append(f"{missing} planned trials without a result")
    listened = {device: soaked[device][1] for device in DEVICES}
    if len(set(listened.values())) != 1:
        found.append("the devices did not listen for the same time")
    elif set(listened.values()) != {hours}:
        found.append(f"{listened['opendot']:g} hours of listening instead of the planned {hours}")
    return found


def score(rows, missing, soaked, repeats, hours, seed):
    lines = []
    for measure, name in (
        ("missed", "missed wake words"),
        ("failed", "commands without a right answer"),
    ):
        for part_name in ["all", *CONDITIONS, FIRST]:
            chosen = [row for row in rows if part_name in ("all", row["condition"], row["language"])]
            if not (part := paired(chosen)):
                continue
            pairs = people(part, measure)
            own, other = (mean(values) for values in zip(*pairs))
            middle, low, _, high = bootstrap(pairs, seed)
            lines.append(
                f"{name}, {part_name}: OpenDot {own:.1%}, Alexa {other:.1%}, "
                f"difference {middle:+.1%} (95% {low:+.1%} to {high:+.1%}), {len(pairs)} people, {len(part)} trials"
            )
    if not (complete := paired(rows)):
        return [*lines, "verdict: withheld, nobody has results with both devices"]
    misses = bootstrap(people(complete, "missed"), seed)[2]
    both = {}
    for device, (accepts, listened, unclear) in soaked.items():
        counted = accepts + (unclear if device == "opendot" else 0)
        low, rate, high = both[device] = rates(counted, listened)
        lines.append(
            f"false light-ups, {device}: {accepts} and {unclear} unclear in {listened:g} h, counted as {counted}, "
            f"{rate:.3f} an hour (one-sided 95% limits {low:.3f} and {high:.3f})"
        )
    (_, own, own_high), (other_low, other, _) = both["opendot"], both["alexa"]
    excess = own - other + math.hypot(own_high - own, other - other_low)
    lines.append(f"upper 95% limit of the difference: missed {misses:+.1%}, false light-ups {excess:+.3f} an hour")
    if found := gaps(rows, missing, soaked, repeats, hours):
        return [*lines, "verdict: withheld, the plan is not complete: " + "; ".join(found)]
    failures = zip(*people(complete, "failed"))
    wrong = " and ".join(f"{mean(values):.1%}" for values in failures)
    shown = "" if misses < 0 and excess < MARGIN else "not shown: "
    claim = f"fewer missed light-ups than this Echo, with false light-ups within +{MARGIN} an hour"
    return [
        *lines,
        f"verdict: {shown}{claim}. Commands without a right answer, not part of it: {wrong}",
    ]


def joined(pieces):
    whole = []
    for name, lines in pieces:
        piece = [found.groups() for line in lines if (found := LINE.fullmatch(line.rstrip()))]
        if not piece:
            raise SystemExit(f"{name}: no line of the agent, so nothing shows that it follows the one before")
        shared = next((n for n in range(min(len(whole), len(piece)), 0, -1) if whole[-n:] == piece[:n]), 0)
        if whole and not shared:
            whole.append(BROKEN)
        whole += piece[shared:]
    return [*whole, BROKEN]


def events(lines):
    for time, text in lines:
        for name, pattern in EVENTS:
            if match := pattern.fullmatch(text):
                yield time, name, int(match[1]) if match.groups() else None


def stretches(lines):
    found, dropped, refused, breaks = [], [], [], {"hole": -1, "life": 0}
    begun, runs = None, {}
    for time, name, value in events(lines):
        if name in breaks:
            breaks[name] += 1
            if begun:
                dropped.append(f"{begun['from']}: no end")
            if found and found[-1]["open"]:
                last = found[-1]
                last["open"] = False
                if name == "hole":
                    found.pop()
                    why = f"the log ends before it is known whether run {last['run']} lit the ring"
                    dropped.append(f"{last['from']}: {why}")
            begun, runs = None, {}
        elif name == "start":
            if begun:
                dropped.append(f"{begun['from']}: no end")
            if found:
                found[-1]["open"] = False
            begun = {"from": time, "run": None, "lit": False, "open": False}
        elif name == "run" and begun:
            begun["run"], runs[value] = value, begun
        elif name == "stop":
            if begun:
                found.append(begun | {"to": time, "ms": value, "open": begun["run"] is not None})
                if begun["run"] is not None:
                    runs[begun["run"]] = found[-1]
            else:
                dropped.append(f"{time}: no beginning")
            begun = None
        elif name == "blue" and value in runs:
            runs[value].update(lit=True, open=False)
        elif name == "refused":
            refused.append(time)
    return found, dropped, refused, breaks


def cut(found, most):
    kept, left = [], most
    for one in found:
        if one["ms"] > left:
            return [*kept, one | {"ms": left, "run": None, "lit": False}]
        kept.append(one)
        left -= one["ms"]
    return kept


def hours(pieces, most=None):
    found, dropped, refused, breaks = stretches(joined(pieces))
    if most is not None:
        found = cut(found, most * HOUR)
    days = {}
    for one in found:
        day = days.setdefault(" ".join(one["to"].split()[:2]), [0, 0])
        day[0] += one["ms"]
        day[1] += one["lit"]
    total = sum(one["ms"] for one in found)
    lit = [one for one in found if one["lit"]]
    dark = [one for one in found if one["run"] is not None and not one["lit"]]
    return [
        *(f"light-up: {one['to']}, run {one['run']}" for one in lit),
        *(f"run without a light: {one['to']}, run {one['run']}" for one in dark),
        *(f"refused: {time}" for time in refused),
        *(f"not counted: {why}" for why in dropped),
        *(f"day: {day}, {ms / HOUR:.2f} hours, {count} light-ups" for day, (ms, count) in days.items()),
        f"total: {total} ms = {total / HOUR:.2f} hours, {len(lit)} light-ups, {len(dark)} runs without a light, "
        f"{len(refused)} refused, {breaks['hole']} holes, {breaks['life']} starts or ends of the agent",
    ]


def main():
    frozen = argparse.ArgumentParser(add_help=False)
    frozen.add_argument("--people", type=int, default=PEOPLE)
    frozen.add_argument("--repeats", type=int, default=REPEATS)
    frozen.add_argument("--hours", type=int, default=HOURS, help="hours of listening, at least %(default)s")
    frozen.add_argument("--seed", type=int, required=True)
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("plan", parents=[frozen])
    read = commands.add_parser("score", parents=[frozen])
    read.add_argument("sheet")
    read.add_argument("soak")
    read.add_argument("--frozen", required=True, help="the digest that was printed with the plan")
    count = commands.add_parser("hours")
    count.add_argument("pieces", nargs="+", help="saved pieces of the log, the oldest first")
    count.add_argument("--stop", type=int, help="stop counting at exactly this many hours")
    options = parser.parse_args()
    if options.command == "hours":
        if options.stop is not None and options.stop < 1:
            parser.error("at least one hour")
        pieces = [(path, open(path, errors="replace").readlines()) for path in options.pieces]
        print("\n".join(hours(pieces, options.stop)))
        return
    if options.people < 1 or options.repeats < 2 or options.hours < HOURS:
        parser.error(f"at least one person, two repeats and {HOURS} hours")
    planned = plan(options.people, options.repeats, options.seed)
    text = written(planned)
    made = digest(options.people, options.repeats, options.hours, options.seed, text)
    if options.command == "plan":
        sys.stdout.write(text)
        print(f"frozen: {made}", file=sys.stderr)
        return
    if options.frozen != made:
        raise SystemExit("people, repeats, hours and seed do not give the plan that was frozen")
    rows, missing = trials(planned, sheet(options.sheet))
    if not rows:
        raise SystemExit("no trial has a result")
    print("\n".join(score(rows, missing, soak(options.soak), options.repeats, options.hours, options.seed)))


if __name__ == "__main__":
    main()

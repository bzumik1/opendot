#!/usr/bin/env python3
import argparse
import csv
import datetime
import fractions
import functools
import hashlib
import io
import itertools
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
SECOND = datetime.timedelta(seconds=1)
MOMENT = datetime.timedelta(milliseconds=1)
APART = 2 * SECOND
WARM_UP = 4 * SECOND
DRIFT = 2e-4
HALF_YEAR = datetime.timedelta(days=184)
SEEN = re.compile(r"(\S+ +\d+ \d\d:\d\d)(:\d\d)?(?:,.*)?")
BROKEN = (None, "the log is broken here")
LINE = re.compile(r"(\S+ +\d+ [\d:]{8}) (?:\S+ ){0,2}opendot-agent(?:\[\d+\])?: (.*)")
EVENTS = [
    (name, re.compile(pattern))
    for name, pattern in (
        ("start", r"wake: listening"),
        ("stop", r"wake: not listening, armed for (\d+) ms"),
        ("run", r"wake: run (\d+)"),
        ("blue", r"voice: run (\d+) blue written after .*"),
        ("started", r"wake: heard .*, started"),
        ("refused", r"wake: heard .*, refused, .*"),
        ("begin", r"test: begin (\S+)"),
        ("end", r"test: end (\S+)"),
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
        for left in halves:
            conditions = list(CONDITIONS)
            draw.shuffle(conditions)
            for condition in conditions:
                block = [device for device in DEVICES for _ in range(repeats // 2)]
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
    return fractions.Fraction(sum(values), len(values))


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
    unit = math.lcm(*(difference.denominator for difference in differences))
    counts = [int(difference * unit) for difference in differences]
    drawn = sorted(sum(draw.choices(counts, k=len(counts))) for _ in range(DRAWS))
    chosen = sum(counts), *(drawn[int(DRAWS * part)] for part in (0.025, 0.95, 0.975))
    return tuple(count / (unit * len(counts)) for count in chosen)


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
            own, other = (float(mean(values)) for values in zip(*pairs))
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
    wrong = " and ".join(f"{float(mean(values)):.1%}" for values in failures)
    shown = "" if misses < 0 and excess < MARGIN else "not shown: "
    claim = f"fewer missed light-ups than this Echo, with false light-ups within +{MARGIN} an hour"
    return [
        *lines,
        f"verdict: {shown}{claim}. Commands without a right answer, not part of it: {wrong}",
    ]


def joined(pieces):
    whole = []
    for name, lines in pieces:
        whole_lines = lines[:-1] if lines and not lines[-1].endswith("\n") else lines
        piece = [found.groups() for line in whole_lines if (found := LINE.fullmatch(line.rstrip()))]
        if not piece:
            raise SystemExit(f"{name}: no line of the agent, so nothing shows that it follows the one before")
        shared = next((n for n in range(min(len(whole), len(piece)), 0, -1) if whole[-n:] == piece[:n]), 0)
        if whole and not shared:
            if piece[0] in whole:
                raise SystemExit(f"{name}: begins within the piece before but does not continue it, so one is damaged")
            whole.append(BROKEN)
        whole += piece[shared:]
    return [*whole, BROKEN]


def events(lines):
    for time, text in lines:
        for name, pattern in EVENTS:
            if match := pattern.fullmatch(text):
                yield time, name, match[1] if match.groups() else None


def stretches(lines):
    found, dropped, refused, windows, breaks = [], [], [], {}, {"hole": -1, "life": 0}
    begun, ended, last, window, runs = None, None, None, None, {}
    for time, name, value in events(lines):
        if name in breaks:
            breaks[name] += 1
            if begun:
                dropped.append(f"{begun['from']}: no end")
            if name == "hole" and last and not last["lit"]:
                found = [one for one in found if one is not last]
                why = f"the log ends before it is known whether run {last['run']} lit the ring"
                dropped.append(f"{last['from']}: {why}")
            begun, ended, last, runs = None, None, None, {}
        elif name == "start":
            if begun:
                dropped.append(f"{begun['from']}: no end")
            begun = {"from": time, "run": None, "lit": False, "refused": None, "window": window}
            ended = None
        elif name == "run" and begun:
            begun["run"], runs[value], last = value, begun, None
        elif name == "stop":
            ended = None
            if begun:
                ended = begun | {
                    "to": time,
                    "ms": int(value),
                    "window": window if begun["window"] == window else None,
                }
                found.append(ended)
                if begun["run"] is not None:
                    last = runs[begun["run"]] = ended
            else:
                dropped.append(f"{time}: no beginning")
            begun = None
        elif name == "blue" and value in runs:
            runs[value]["lit"] = True
        elif name == "started" and ended and ended["run"] is None:
            found.pop()
            dropped.append(f"{ended['from']}: a hit started a run without a number")
            ended = None
        elif name == "refused" and ended:
            ended["refused"] = time
        elif name == "refused":
            refused.append(time)
        elif name == "begin":
            last = None
            window = None if value in windows else value
            windows[value] = None if value in windows else (time, None)
        elif name == "end":
            last = None
            windows[value] = (windows[value][0], time) if window == value else None
            window = None if window == value else window
    return found, dropped, refused, windows, breaks


def within(found, windows, names):
    for name in names:
        if not windows.get(name) or not windows[name][1]:
            raise SystemExit(f"window {name}: the log must show its beginning and its end, once each")
    return [one for one in found if one["window"] in names]


@functools.cache
def clock(text, near):
    found = []
    for year in (near.year - 1, near.year, near.year + 1):
        try:
            found.append(datetime.datetime.strptime(f"{year} {text}", "%Y %b %d %H:%M:%S"))
        except ValueError:
            continue
    nearest = min(found, key=lambda moment: abs(moment - near), default=datetime.datetime.min)
    if abs(nearest - near) > HALF_YEAR:
        raise SystemExit(f"{text}: no such time around {near:%Y-%m-%d}")
    return nearest


def cut(found, most, near):
    kept, left = [], most
    for one in found:
        if left == 0:
            break
        if one["ms"] > left:
            end = clock(one["to"], near) - (one["ms"] - left) * MOMENT
            to = f"{end:%b} {end.day} {end:%H:%M:%S}"
            one = one | {
                "to": to,
                "end": end,
                "whole": one["ms"],
                "ms": left,
                "run": None,
                "lit": False,
                "refused": None,
            }
        kept.append(one)
        left -= one["ms"]
    return kept


def orderly(lines, names, near):
    window, placed = None, []
    for time, text in lines:
        if time is None:
            continue
        name, value = next(((name, value) for _, name, value in events([(time, text)])), (None, None))
        window = value if name == "begin" else window
        placed.append((clock(time, near), window))
        window = None if name == "end" else window
    for name in names or (None,):
        inside = [moment for moment, window in placed if name in (None, window)]
        apart = [moment for moment, window in placed if name not in (None, window)]
        back = any(after < before for before, after in itertools.pairwise(inside))
        if back or any(inside[0] < moment < inside[-1] for moment in apart):
            place = f"window {name}" if name else "the log"
            raise SystemExit(f"{place}: the clock of the unit went back, so its times mean more than one moment")


def heard(one, near):
    begin = clock(one["from"], near)
    end = one.get("end") or clock(one["to"], near)
    length = one["ms"] * MOMENT
    drift = SECOND + DRIFT * one.get("whole", one["ms"]) * MOMENT
    steady = -drift <= end - begin - length <= WARM_UP + drift
    surely = (max(begin, end - length) + SECOND, min(begin + length, end)) if steady else None
    return surely, (min(begin, end - length), max(begin + length, end) + SECOND)


def others(found, lines, near):
    spans = [heard(one, near) for one in found if one["ms"]]
    listed = {"counted": [], "unclear": [], "outside": []}
    for line in filter(None, map(str.strip, lines)):
        if not (match := SEEN.fullmatch(line)):
            raise SystemExit(f"{line!r}: a light-up is a line like Dec 26 21:00:03 or Dec 26 21:00")
        moment = clock(match[1] + (match[2] or ":00"), near)
        first, last = moment - APART, moment + (SECOND if match[2] else 60 * SECOND) + APART
        if any(surely and surely[0] <= first and last <= surely[1] for surely, _ in spans):
            name = "counted"
        else:
            name = "unclear" if any(first < end and begin < last for _, (begin, end) in spans) else "outside"
        listed[name].append(line)
    return [
        *(f"other device, {name}: {line}" for name, held in listed.items() for line in held),
        "other device: " + ", ".join(f"{len(held)} {name}" for name, held in listed.items()),
    ]


def hours(pieces, near, most=None, names=(), other=None):
    lines = joined(pieces)
    found, dropped, refused, windows, breaks = stretches(lines)
    if names:
        found = within(found, windows, names)
    if other is not None:
        orderly(lines, names, near)
    if most is not None:
        found = cut(found, most * HOUR, near)
    days = {}
    for one in found:
        day = days.setdefault(" ".join(one["to"].split()[:2]), [0, 0])
        day[0] += one["ms"]
        day[1] += one["lit"]
    total = sum(one["ms"] for one in found)
    lit = [one for one in found if one["lit"]]
    dark = [one for one in found if one["run"] is not None and not one["lit"]]
    turned = [one["refused"] for one in found if one["refused"]]
    spans = {name: span or ("?", "?") for name, span in windows.items()}
    return [
        *(f"window: {name}, {begin} to {end or '?'}" for name, (begin, end) in spans.items()),
        *(f"light-up: {one['to']}, run {one['run']}" for one in lit),
        *(f"run without a light: {one['to']}, run {one['run']}" for one in dark),
        *(f"refused: {time}" for time in turned),
        *(f"refused outside a whole stretch: {time}" for time in refused),
        *(f"not counted: {why}" for why in dropped),
        *(f"day: {day}, {ms / HOUR:.2f} hours, {count} light-ups" for day, (ms, count) in days.items()),
        *([] if other is None else others(found, other, near)),
        (
            f"total: {total} ms = {total / HOUR:.2f} hours, {len(lit)} light-ups, {len(dark)} runs without a light, "
            f"{len(turned)} refused; in the whole log {breaks['hole']} holes, "
            f"{breaks['life']} starts or ends of the agent"
        ),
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
    count.add_argument(
        "--near", type=datetime.datetime.fromisoformat, required=True, help="a day of the test, as 2026-12-26"
    )
    count.add_argument("--stop", type=int, help="stop counting at exactly this many hours")
    count.add_argument("--window", action="append", default=[], help="count only this window; may be repeated")
    count.add_argument("--other", help="times at which the other device lit up for nothing, one a line")
    options = parser.parse_args()
    if options.command == "hours":
        if options.stop is not None and options.stop < 1:
            parser.error("at least one hour")
        pieces = [(path, open(path, errors="replace").readlines()) for path in options.pieces]
        other = open(options.other).readlines() if options.other else None
        print("\n".join(hours(pieces, options.near, options.stop, options.window, other)))
        return
    if options.people < 1 or options.repeats < 2 or options.repeats % 2 or options.hours < HOURS:
        parser.error(f"at least one person, two repeats and {HOURS} hours, and an even number of repeats")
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

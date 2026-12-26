#!/usr/bin/env python3
import argparse
import csv
import math
import random
import sys

DEVICES = {"opendot": "Okay Nabu", "alexa": "Alexa"}
CONDITIONS = {
    "near": "1 m, quiet room",
    "far": "3 m, quiet room",
    "noise": "3 m, television from the loudspeaker",
    "breath": "2 m, quiet room, no pause before the command",
}
FIELDS = ["number", "person", "accent", "left", "condition", "device", "say", "answer", "woke", "right", "note"]
SOAK = ["device", "hours", "accepts"]
FILLED = ("accent", "woke", "right", "note")
PLANNED = [field for field in FIELDS if field not in FILLED]
MARGIN = 0.02
DRAWS = 10_000
PEOPLE = 20
HOURS = 336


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
                    rows.append({
                        "number": len(rows) + 1, "person": f"P{person + 1:02}", "accent": "", "left": left,
                        "condition": condition, "device": device,
                        "say": f"{DEVICES[device]}{pause}what is {a} plus {b}?", "answer": a + b,
                        "woke": "", "right": "", "note": "",
                    })
    return rows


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


def sheet(path):
    with open(path, newline="") as file:
        rows = list(csv.DictReader(file))
    if not rows or list(rows[0]) != FIELDS or any(None in row or None in row.values() for row in rows):
        raise SystemExit(f"{path}: not a trial sheet of this tool")
    numbers = [row["number"] for row in rows]
    if len(set(numbers)) != len(numbers):
        raise SystemExit(f"{path}: a trial number appears twice")
    return rows


def balanced(planned):
    cells = {}
    for row in planned:
        cells.setdefault((row["person"], row["condition"]), {device: 0 for device in DEVICES})[row["device"]] += 1
    counts = [count for cell in cells.values() for count in cell.values()]
    persons = {row["person"] for row in planned}
    return len(cells) == len(persons) * len(CONDITIONS) and len(set(counts)) == 1


def trials(planned, rows):
    for row in planned:
        if row["device"] not in DEVICES or row["condition"] not in CONDITIONS:
            raise SystemExit(f"trial {row['number']}: unknown device or condition")
    if any(row[field] for row in planned for field in FILLED):
        raise SystemExit("the plan is filled in, keep the one that was made before the first trial")
    if not balanced(planned):
        raise SystemExit("the plan does not give every person the same trials on both devices")
    expected = {row["number"]: row for row in planned}
    accents, found = {}, []
    for row in rows:
        number = row["number"]
        if number not in expected:
            raise SystemExit(f"trial {number}: not in the plan")
        for field in PLANNED:
            if row[field] != expected[number][field]:
                raise SystemExit(f"trial {number}: {field} is not the planned one")
        if accents.setdefault(row["person"], row["accent"]) != row["accent"]:
            raise SystemExit(f"trial {number}: {row['person']} has two accents")
        if row["woke"] == row["right"] == "":
            continue
        row = row | {"missed": 1 - flag(row, "woke"), "failed": 1 - flag(row, "right")}
        if row["missed"] and not row["failed"]:
            raise SystemExit(f"trial {number}: a right answer without a reaction")
        found.append(row)
    return found, len(planned) - len(found)


def mean(values):
    return sum(values) / len(values)


def people(rows, measure):
    table = {}
    for row in rows:
        table.setdefault(row["person"], {device: [] for device in DEVICES})[row["device"]].append(row[measure])
    for person, devices in table.items():
        if not all(devices.values()):
            raise SystemExit(f"{person} has trials with one device only")
    return [tuple(mean(devices[device]) for device in DEVICES) for _, devices in sorted(table.items())]


def bootstrap(pairs, seed):
    draw = random.Random(seed)
    differences = [own - other for own, other in pairs]
    drawn = sorted(mean(draw.choices(differences, k=len(pairs))) for _ in range(DRAWS))
    return mean(differences), drawn[int(DRAWS * 0.025)], drawn[int(DRAWS * 0.95)], drawn[int(DRAWS * 0.975)]


def soak(path):
    with open(path, newline="") as file:
        rows = list(csv.DictReader(file))
    if not rows or list(rows[0]) != SOAK or sorted(row["device"] for row in rows) != sorted(DEVICES):
        raise SystemExit("the soak file needs device,hours,accepts with one line per device")
    found = {row["device"]: (int(row["accepts"]), float(row["hours"])) for row in rows}
    for device, (accepts, hours) in found.items():
        if accepts < 0 or not 0 < hours < math.inf:
            raise SystemExit(f"{device}: impossible soak")
    return found


def gaps(rows, missing, soaked, hours):
    found = []
    persons = len({row["person"] for row in rows})
    if persons < PEOPLE:
        found.append(f"{persons} of at least {PEOPLE} people")
    if absent := sorted(set(CONDITIONS) - {row["condition"] for row in rows}):
        found.append(f"no trial of {', '.join(absent)}")
    if missing:
        found.append(f"{missing} planned trials without a result")
    listened = {device: soaked[device][1] for device in DEVICES}
    if len(set(listened.values())) != 1:
        found.append("the devices did not listen for the same time")
    if min(listened.values()) < hours:
        found.append(f"{min(listened.values()):g} of {hours:g} planned hours of listening")
    return found


def score(rows, missing, soaked, hours, seed):
    lines = []
    for measure, name in (("missed", "missed wake words"), ("failed", "commands without a right answer")):
        for condition in [None, *CONDITIONS]:
            part = [row for row in rows if condition in (None, row["condition"])]
            if not part:
                continue
            pairs = people(part, measure)
            own, other = (mean(values) for values in zip(*pairs))
            middle, low, _, high = bootstrap(pairs, seed)
            lines.append(
                f"{name}, {condition or 'all'}: OpenDot {own:.1%}, Alexa {other:.1%}, "
                f"difference {middle:+.1%} (95% {low:+.1%} to {high:+.1%}), {len(pairs)} people, {len(part)} trials"
            )
    pairs = people(rows, "missed")
    misses = bootstrap(pairs, seed)[2]
    both = {device: rates(*soaked[device]) for device in DEVICES}
    for device, (low, rate, high) in both.items():
        lines.append(
            f"false accepts, {device}: {soaked[device][0]} in {soaked[device][1]:g} h, "
            f"{rate:.3f} an hour (one-sided 95% limits {low:.3f} and {high:.3f})"
        )
    (_, own, own_high), (other_low, other, _) = both["opendot"], both["alexa"]
    excess = own - other + math.hypot(own_high - own, other - other_low)
    lines.append(f"upper 95% limit of the difference: missed {misses:+.1%}, false accepts {excess:+.3f} an hour")
    if found := gaps(rows, missing, soaked, hours):
        return [*lines, "verdict: withheld, the plan is not complete: " + "; ".join(found)]
    better = misses < 0 and excess < MARGIN
    return [*lines, "verdict: " + ("better than this Echo in this room" if better else "not shown")]


def main():
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    make = commands.add_parser("plan")
    make.add_argument("--people", type=int, default=PEOPLE)
    make.add_argument("--repeats", type=int, default=6)
    make.add_argument("--seed", type=int, required=True)
    read = commands.add_parser("score")
    read.add_argument("plan")
    read.add_argument("sheet")
    read.add_argument("soak")
    read.add_argument("--hours", type=float, default=HOURS, help="planned hours of listening, at least %(default)s")
    read.add_argument("--seed", type=int, required=True)
    options = parser.parse_args()
    if options.command == "plan":
        if options.people < 1 or options.repeats < 2:
            parser.error("at least one person and two repeats")
        writer = csv.DictWriter(sys.stdout, FIELDS)
        writer.writeheader()
        writer.writerows(plan(options.people, options.repeats, options.seed))
    else:
        if not HOURS <= options.hours < math.inf:
            parser.error(f"at least {HOURS} planned hours")
        rows, missing = trials(sheet(options.plan), sheet(options.sheet))
        if not rows:
            raise SystemExit("no trial has a result")
        print("\n".join(score(rows, missing, soak(options.soak), options.hours, options.seed)))


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
import argparse
import cmath
import csv
import hashlib
import json
import math
import random
import statistics
import sys
import wave
from array import array
from itertools import accumulate, repeat
from operator import add, mul, rshift
from pathlib import Path

HOP = 0.005
COARSE = 4
LEAD = 3.0
MATCH = 0.65
EXTRA_MATCH = 0.85
ECHO_DECAY_DB_PER_S = 100.0
ABOVE_NOISE_DB = 10.0
BELOW_COMMAND_DB = 35.0
BELOW_ANSWER_DB = 25.0
MERGE = 0.1
SHORTEST_SOUND = 0.06
SILENCE = 0.2
LONGEST_SILENCE = 5.0
TONE_LONGEST = 1.0
TONE_LATEST = 2.0
TONE_PURITY = 0.9
TONE_LOWEST_HZ = 400
MARGIN_MEDIAN = 0.2
MARGIN_P90 = 0.5
MARGIN_CUT = 0.05
MARGIN_SILENCES = 1.0
FEW_MEDIAN = 10
FEW_P90 = 16
FEW_PAUSES = 10
FEW_MINUTES = 1.0
PER_ROUND = 20
RESAMPLES = 4000
COLUMNS = ["position", "name", "sha256", "status", "score", "speech_end_s", "wake_end_s", "tone_s",
           "answer_start_s", "delay_s", "answer_end_s", "answer_s", "silences", "note", "cut_off", "wrong"]


def fail(message):
    raise SystemExit(f"echo-comparison: {message}")


def open_wav(path):
    try:
        stream = wave.open(str(path), "rb")
    except (OSError, EOFError, wave.Error) as error:
        fail(f"cannot read {path}: {error}")
    if stream.getnchannels() not in (1, 2) or stream.getsampwidth() not in (2, 3):
        fail(f"{path}: need mono or stereo, 16 or 24 bit PCM")
    if not 16000 <= stream.getframerate() <= 48000:
        fail(f"{path}: need 16 to 48 kHz")
    return stream


def read_mono(stream, frames):
    data = stream.readframes(frames)
    if stream.getsampwidth() == 3:
        narrow = bytearray(len(data) // 3 * 2)
        narrow[0::2] = data[1::3]
        narrow[1::2] = data[2::3]
        data = bytes(narrow)
    samples = array("h", data[:len(data) // 2 * 2])
    if stream.getnchannels() == 2:
        samples = array("h", map(rshift, map(add, samples[0::2], samples[1::2]), repeat(1)))
    return samples


def envelope(path):
    levels = array("d")
    with open_wav(path) as stream:
        rate = stream.getframerate()
        total = stream.getnframes()
        done = 0
        block = 0
        pending = array("h")
        while done < total:
            chunk = read_mono(stream, rate)
            if not chunk:
                break
            done += len(chunk)
            pending.extend(chunk)
            used = 0
            base = round(block * rate * HOP)
            while True:
                end = round((block + 1) * rate * HOP) - base
                if end > len(pending):
                    break
                part = pending[used:end]
                mean = sum(part) / len(part)
                power = sum(map(mul, part, part)) / len(part) - mean * mean
                levels.append(math.sqrt(max(power, 0.0)))
                used = end
                block += 1
            del pending[:used]
    return levels


def gain(db):
    return 10 ** (db / 20)


def percentile(values, share):
    ordered = sorted(values)
    place = (len(ordered) - 1) * share
    low = int(place)
    high = min(low + 1, len(ordered) - 1)
    return ordered[low] + (ordered[high] - ordered[low]) * (place - low)


def runs(flags, merge):
    found = []
    for index, flag in enumerate(flags):
        if not flag:
            continue
        if found and (index - found[-1][1]) * HOP < merge:
            found[-1][1] = index + 1
            found[-1][2] += 1
        else:
            found.append([index, index + 1, 1])
    return found


def speech_bounds(levels, path):
    peak = max(levels, default=0.0)
    noise = percentile(levels, 0.1) if levels else 0.0
    threshold = max(peak * gain(-BELOW_COMMAND_DB), min(noise * gain(ABOVE_NOISE_DB), peak * gain(-25)), 3.0)
    spoken = [run for run in runs([level > threshold for level in levels], 0.02) if run[2] >= 4]
    if not spoken:
        fail(f"{path}: no speech found")
    return spoken[0][0], spoken[-1][1]


def make(args):
    files = sorted(path for path in Path(args.commands).iterdir() if path.suffix.lower() == ".wav")
    if not files:
        fail(f"no WAV files in {args.commands}")
    if args.repeat < 1 or args.gap < 2:
        fail("--repeat needs at least 1 and --gap at least 2 seconds")
    wake_ends = json.loads(Path(args.wake_ends).read_text()) if args.wake_ends else {}
    unknown = sorted(set(wake_ends) - {path.name for path in files})
    if unknown:
        fail(f"--wake-ends names unknown files: {', '.join(unknown)}")
    commands, audio, rate = {}, {}, None
    for path in files:
        with open_wav(path) as stream:
            if rate is None:
                rate = stream.getframerate()
            if stream.getframerate() != rate:
                fail("all commands need the same sample rate")
            samples = read_mono(stream, stream.getnframes())
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        if digest in commands:
            fail(f"{path.name} and {commands[digest]['name']} are the same file")
        levels = envelope(path)
        first, last = speech_bounds(levels, path)
        commands[digest] = {"name": path.name, "speech_start_s": round(first * HOP, 3),
                            "speech_end_s": round(last * HOP, 3), "wake_end_s": wake_ends.get(path.name),
                            "envelope": [round(level, 1) for level in levels[first:last]]}
        audio[digest] = samples
    order = []
    shuffle = random.Random(args.seed)
    for _ in range(args.repeat):
        block = list(commands)
        shuffle.shuffle(block)
        order.extend(block)
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    if (out / "session.wav").exists() or (out / "session.json").exists():
        fail(f"{out} already has a session")
    slots, position = [], 0
    with wave.open(str(out / "session.wav"), "wb") as stream:
        stream.setnchannels(1)
        stream.setsampwidth(2)
        stream.setframerate(rate)

        def write(samples):
            nonlocal position
            stream.writeframes(samples.tobytes())
            position += len(samples)

        write(array("h", bytes(2 * round(LEAD * rate))))
        for digest in order:
            slots.append({"sha256": digest, "start_s": position / rate})
            write(audio[digest])
            end = slots[-1]["start_s"] + commands[digest]["speech_end_s"]
            write(array("h", bytes(2 * max(0, round((end + args.gap) * rate) - position))))
    session = {"version": 1, "seed": args.seed, "gap_s": args.gap, "duration_s": position / rate,
               "commands": commands, "slots": slots}
    (out / "session.json").write_text(json.dumps(session) + "\n")
    print(f"{out / 'session.wav'}: {len(order)} commands, {position / rate / 60:.1f} minutes")


class Correlator:
    def __init__(self, levels):
        self.levels = levels
        self.sums = array("d", accumulate(levels, initial=0.0))
        self.squares = array("d", accumulate(map(mul, levels, levels), initial=0.0))

    def scores(self, template, starts):
        size = len(template)
        mean = sum(template) / size
        centred = array("d", (value - mean for value in template))
        norm = math.sqrt(sum(map(mul, centred, centred)))
        for start in starts:
            total = self.sums[start + size] - self.sums[start]
            spread = self.squares[start + size] - self.squares[start] - total * total / size
            if spread <= 1e-9 or norm == 0:
                yield 0.0
                continue
            yield sum(map(mul, centred, self.levels[start:start + size])) / (norm * math.sqrt(spread))


def coarsen(levels):
    return array("d", (sum(levels[i:i + COARSE]) / COARSE
                       for i in range(0, len(levels) - COARSE + 1, COARSE)))


def peaks(correlator, template):
    count = len(correlator.levels) - len(template) + 1
    if count <= 0:
        return []
    scores = array("d", correlator.scores(template, range(count)))
    apart = 1.0 / (HOP * COARSE)
    chosen = []
    for index in sorted((i for i in range(count) if scores[i] >= MATCH - 0.05), key=lambda i: -scores[i]):
        if all(abs(index - other) > apart for other, _ in chosen):
            chosen.append((index, scores[index]))
    return [(index * HOP * COARSE, score) for index, score in chosen]


def align(session, candidates):
    anchors = [slot["start_s"] + session["commands"][slot["sha256"]]["speech_start_s"]
               for slot in session["slots"]]
    offsets = [found - anchor for anchor, slot in zip(anchors, session["slots"])
               for found, _ in candidates[slot["sha256"]]]
    best, inliers = 0.0, []
    for offset in offsets:
        total, members = 0.0, []
        for anchor, slot in zip(anchors, session["slots"]):
            near = [(score, found) for found, score in candidates[slot["sha256"]]
                    if abs(found - anchor - offset) <= 0.5]
            if near:
                score, found = max(near)
                total += max(0.0, score - 0.6)
                members.append((anchor, found))
        if total > best:
            best, inliers = total, members
    if not inliers:
        return anchors, None
    xs, ys = [x for x, _ in inliers], [y for _, y in inliers]
    slope = 1.0
    if max(xs) - min(xs) > 30:
        slope = statistics.linear_regression(xs, ys).slope
        slope = min(max(slope, 0.9995), 1.0005)
    offset = statistics.median(y - slope * x for x, y in inliers)
    return anchors, (slope, offset)


def locate(correlator, template, expected):
    centre = round(expected / HOP)
    low = max(0, centre - 100)
    high = min(len(correlator.levels) - len(template), centre + 100)
    if high < low:
        return None, 0.0
    scores = list(correlator.scores(template, range(low, high + 1)))
    best = max(range(len(scores)), key=scores.__getitem__)
    shift = 0.0
    if 0 < best < len(scores) - 1:
        before, peak, after = scores[best - 1:best + 2]
        curve = before - 2 * peak + after
        if curve < 0:
            shift = 0.5 * (before - after) / curve
    return (low + best + shift) * HOP, scores[best]


def fft(values):
    size = len(values)
    if size == 1:
        return values
    even, odd = fft(values[0::2]), fft(values[1::2])
    turned = [cmath.exp(-2j * math.pi * k / size) * odd[k] for k in range(size // 2)]
    return [e + t for e, t in zip(even, turned)] + [e - t for e, t in zip(even, turned)]


def is_tone(recording, start, end):
    with open_wav(recording) as stream:
        rate = stream.getframerate()
        stream.setpos(min(round(start * rate), stream.getnframes()))
        samples = read_mono(stream, round((end - start) * rate))
    size = 1
    while size < rate * 0.032:
        size *= 2
    window = [0.5 - 0.5 * math.cos(2 * math.pi * i / size) for i in range(size)]
    frames = []
    for at in range(0, max(1, len(samples) - size + 1), size // 2):
        part = list(samples[at:at + size])
        part += [0] * (size - len(part))
        spectrum = fft([s * w for s, w in zip(part, window)])
        power = [abs(value) ** 2 for value in spectrum[:size // 2]]
        low = max(1, round(100 * size / rate))
        power[:low] = [0.0] * low
        total = sum(power)
        held, strongest = 0.0, 0
        for turn in range(2):
            top = max(range(len(power)), key=power.__getitem__)
            if turn == 0:
                strongest = top
            a, b = max(0, top - 3), min(len(power), top + 4)
            held += sum(power[a:b])
            power[a:b] = [0.0] * (b - a)
        frames.append((total, held, strongest * rate / size))
    energy = sum(total for total, _, _ in frames)
    if energy <= 0 or sum(held for _, held, _ in frames) / energy < TONE_PURITY:
        return False
    loud = max(total for total, _, _ in frames) * 0.1
    notes = []
    for total, _, hz in frames:
        if total >= loud:
            if hz < TONE_LOWEST_HZ:
                return False
            if all(abs(hz - note) > 70 for note in notes):
                notes.append(hz)
    return len(notes) <= 3


def answer(recording, levels, speech_end, window_end, noise):
    first = max(0, round(speech_end / HOP))
    last = min(len(levels), round(window_end / HOP))
    command = max(levels[max(0, first - 200):first + 1], default=0.0)
    floor = max(noise * gain(ABOVE_NOISE_DB), command * gain(-BELOW_COMMAND_DB), 2.0)
    flags, clear = [], False
    for index in range(first, last):
        tail = command * gain(-ECHO_DECAY_DB_PER_S * (index - first) * HOP)
        if levels[index] <= floor:
            clear = True
        flags.append(levels[index] > floor and (clear or levels[index] > tail))
        if flags[-1] and levels[index] > tail:
            clear = True
    sounds = [run for run in runs(flags, MERGE) if run[2] * HOP >= SHORTEST_SOUND]
    result = {"tone": None, "start": None, "end": None, "silences": [], "later": False, "open": False}
    while sounds:
        start, end = (first + sounds[0][0]) * HOP, (first + sounds[0][1]) * HOP
        if not (start - speech_end <= TONE_LATEST and end - start <= TONE_LONGEST
                and is_tone(recording, start, end)):
            break
        if result["tone"] is None:
            result["tone"] = start
        del sounds[0]
    if not sounds:
        return result
    kept = [sounds[0]]
    for run in sounds[1:]:
        if (run[0] - kept[-1][1]) * HOP > LONGEST_SILENCE:
            result["later"] = True
            break
        kept.append(run)
    start, end = first + kept[0][0], first + kept[-1][1]
    result["start"], result["end"] = start * HOP, end * HOP
    result["open"] = (last - end) * HOP < SILENCE
    body = levels[start:end]
    quiet = max(floor, percentile(body, 0.9) * gain(-BELOW_ANSWER_DB))
    heard = runs([level > quiet for level in body], HOP * 1.5)
    for before, after in zip(heard, heard[1:]):
        length = (after[0] - before[1]) * HOP
        if length > SILENCE + 1e-9:
            result["silences"].append(((start + before[1]) * HOP, length))
    return result


def analyse(session, recording):
    levels = envelope(recording)
    if not levels:
        fail("the recording is empty")
    commands = session["commands"]
    correlator = Correlator(levels)
    coarse = Correlator(coarsen(levels))
    candidates = {digest: peaks(coarse, coarsen(command["envelope"])) for digest, command in commands.items()}
    anchors, model = align(session, candidates)
    noise = percentile(levels, 0.1)
    found = []
    for anchor, slot in zip(anchors, session["slots"]):
        command = commands[slot["sha256"]]
        start, score, predicted = None, 0.0, None
        if model:
            predicted = model[0] * anchor + model[1]
            start, score = locate(correlator, command["envelope"], predicted)
        found.append((slot, command, predicted, start if score >= MATCH else None, score))
    spans = [(p, p + len(c["envelope"]) * HOP) for _, c, p, start, _ in found if start is not None]
    extras = [at for digest, places in candidates.items() for at, score in places
              if score >= EXTRA_MATCH and all(at + len(commands[digest]["envelope"]) * HOP < a - 0.5
                                              or at > b + 0.5 for a, b in spans)]
    rows = []
    duration = len(levels) * HOP
    for number, (slot, command, predicted, start, score) in enumerate(found):
        row = dict.fromkeys(COLUMNS, "")
        row.update(position=number + 1, name=command["name"], sha256=slot["sha256"],
                   status="not_found", score=f"{score:.2f}")
        rows.append(row)
        if start is None:
            continue
        length = (command["speech_end_s"] - command["speech_start_s"]) * model[0]
        speech_end = start + length
        row["speech_end_s"] = f"{speech_end:.3f}"
        if command["wake_end_s"] is not None:
            row["wake_end_s"] = f"{start + (command['wake_end_s'] - command['speech_start_s']) * model[0]:.3f}"
        if number + 1 < len(found) and found[number + 1][2] is not None:
            window_end = found[number + 1][2] - 0.05
        else:
            window_end = speech_end + session["gap_s"]
        if any(speech_end < at < window_end for at in extras):
            row.update(status="disturbed", note="a command was heard again in the gap")
            continue
        heard = answer(recording, levels, speech_end, min(window_end, duration), noise)
        notes = []
        if heard["tone"] is not None:
            row["tone_s"] = f"{heard['tone']:.3f}"
        if heard["start"] is None:
            row["status"] = "incomplete" if duration < window_end - 0.1 else "no_answer"
            continue
        row.update(status="answered", answer_start_s=f"{heard['start']:.3f}",
                   delay_s=f"{heard['start'] - speech_end:.3f}", answer_end_s=f"{heard['end']:.3f}",
                   answer_s=f"{heard['end'] - heard['start']:.3f}",
                   silences=";".join(f"{at:.3f}:{length:.3f}" for at, length in heard["silences"]))
        if heard["open"]:
            notes.append("answer end unknown")
        if heard["later"]:
            notes.append("later sound ignored")
        row["note"] = ", ".join(notes)
    return rows


def read(args):
    session = json.loads(Path(args.session).read_text())
    if session.get("version") != 1:
        fail("unknown session file")
    if Path(args.out).exists():
        fail(f"{args.out} exists; it may hold columns filled by hand")
    rows = analyse(session, args.recording)
    with open(args.out, "x", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(stream, COLUMNS)
        writer.writeheader()
        writer.writerows(rows)
    counts = {}
    for row in rows:
        counts[row["status"]] = counts.get(row["status"], 0) + 1
    print(f"{args.out}: " + ", ".join(f"{count} {status}" for status, count in sorted(counts.items())))


def marked(row, column):
    value = (row.get(column) or "").strip().lower()
    if value in ("y", "yes", "1"):
        return True
    if value in ("n", "no", "0"):
        return False
    if value:
        fail(f"column {column}: write y or n, not {value!r}")
    return None


def load(paths):
    rows = []
    for path in paths:
        with open(path, newline="", encoding="utf-8-sig") as stream:
            sample = stream.readline()
            stream.seek(0)
            reader = csv.DictReader(stream, delimiter=";" if sample.count(";") > sample.count(",") else ",")
            if not set(COLUMNS) <= set(reader.fieldnames or []):
                fail(f"{path}: not a CSV written by read")
            rows.extend(reader)
    return rows


def usable(row):
    return row["status"] == "answered" and not marked(row, "wrong") and not marked(row, "cut_off")


def per_command(rows):
    grouped = {}
    for row in rows:
        if row["status"] in ("answered", "no_answer"):
            grouped.setdefault(row["name"], []).append(row)
    return grouped


def delays(rows):
    return [float(row["delay_s"]) for row in rows if usable(row)]


def silence_count(row):
    return len([part for part in row["silences"].split(";") if part])


def bootstrap(keys, statistic):
    draw = random.Random(20261227)
    values = []
    for _ in range(RESAMPLES):
        value = statistic([keys[draw.randrange(len(keys))] for _ in keys])
        if value is not None:
            values.append(value)
    if len(values) < RESAMPLES * 0.9:
        return None
    return percentile(values, 0.025), percentile(values, 0.975)


def verdict(interval, margin, unit):
    low, high = interval
    if high <= 0:
        return "met"
    if high <= margin:
        return f"met within the margin of {margin:g} {unit}"
    if low > margin:
        return "not met"
    return "not decided"


def signed(value, digits=2):
    return f"{value:+.{digits}f}"


def span(interval, digits=2):
    return "-" if interval is None else f"{signed(interval[0], digits)} to {signed(interval[1], digits)}"


def compare_tables(ours_rows, stock_rows):
    sides = [ours_rows, stock_rows]
    grouped = [per_command(rows) for rows in sides]
    keys = sorted(set(grouped[0]) & set(grouped[1]))
    lines = ["| | OpenDot | stock Echo |", "|---|---|---|"]

    def both(label, value):
        lines.append(f"| {label} | {value(sides[0])} | {value(sides[1])} |")

    def count(status):
        return lambda rows: sum(row["status"] == status for row in rows)

    def checked(column):
        def text(rows):
            values = [marked(row, column) for row in rows if row["status"] in ("answered", "no_answer")]
            known = [value for value in values if value is not None]
            return f"{sum(known)} of {len(known)} checked" if known else "not filled"
        return text

    def quantile(share):
        return lambda rows: f"{percentile(delays(rows), share):.2f} s" if delays(rows) else "-"

    def rate(rows):
        answered = [row for row in rows if usable(row)]
        minutes = sum(float(row["answer_s"]) for row in answered) / 60
        total = sum(map(silence_count, answered))
        return f"{total / minutes:.1f} ({total} in {minutes:.1f} min)" if minutes else "-"

    both("commands", len)
    for label, status in (("answered", "answered"), ("no answer", "no_answer"), ("not found", "not_found"),
                          ("disturbed", "disturbed"), ("recording too short", "incomplete")):
        both(label, count(status))
    both("end tone heard", lambda rows: sum(bool(row["tone_s"]) for row in rows))
    both("cut off", checked("cut_off"))
    both("wrong answer", checked("wrong"))
    both("delays used", lambda rows: len(delays(rows)))
    both("delay, median", quantile(0.5))
    both("delay, 90th percentile", quantile(0.9))
    both("silences above 200 ms per minute of answer", rate)

    timed = [key for key in keys if delays(grouped[0][key]) and delays(grouped[1][key])]
    differences = [statistics.median(delays(grouped[0][key])) - statistics.median(delays(grouped[1][key]))
                   for key in timed]
    lines += ["", "| command | OpenDot | stock Echo | difference |", "|---|---|---|---|"]
    for key, difference in zip(timed, differences):
        lines.append(f"| {key} | {statistics.median(delays(grouped[0][key])):.2f} s | "
                     f"{statistics.median(delays(grouped[1][key])):.2f} s | {signed(difference)} s |")

    goals = []
    unanswered = [sum(row["status"] == "no_answer" for key in keys for row in side[key])
                  / max(1, sum(len(side[key]) for key in keys)) for side in grouped]
    if timed:
        by_key = dict(zip(timed, differences))
        interval = bootstrap(timed, lambda chosen: statistics.median(by_key[key] for key in chosen))
        goals.append(("paired difference per command, median", signed(statistics.median(differences)) + " s",
                      interval, None))
    for label, share, margin, few in (("delay, median", 0.5, MARGIN_MEDIAN, FEW_MEDIAN),
                                      ("delay, 90th percentile", 0.9, MARGIN_P90, FEW_P90)):
        def difference(chosen, share=share):
            pooled = [[value for key in chosen for value in delays(side[key])] for side in grouped]
            return percentile(pooled[0], share) - percentile(pooled[1], share)

        if not timed:
            goals.append((label, "-", None, "not decided: no command answered by both"))
            continue
        interval = bootstrap(timed, difference)
        if len(timed) < few:
            result = f"not decided: too few commands ({len(timed)}, need {few})"
        else:
            result = verdict(interval, margin, "s")
            if unanswered[0] > unanswered[1] and result.startswith("met"):
                result = "not decided: OpenDot left more commands unanswered"
        goals.append((label, signed(difference(timed)) + " s", interval, result))

    def cut_rows(side, key):
        return [row for row in side[key] if marked(row, "cut_off") is not None]

    pauses = [key for key in keys if key.startswith("pause-")
              and cut_rows(grouped[0], key) and cut_rows(grouped[1], key)]
    totals = [sum(len(cut_rows(side, key)) for key in pauses) for side in grouped]

    def cut_difference(chosen):
        shares = [[marked(row, "cut_off") for key in chosen for row in cut_rows(side, key)] for side in grouped]
        return sum(shares[0]) / len(shares[0]) - sum(shares[1]) / len(shares[1])

    if not pauses or min(totals) < FEW_PAUSES:
        goals.append(("commands cut off", "-", None,
                      f"not decided: need {FEW_PAUSES} checked pause- commands for each device, "
                      f"have {totals[0]} and {totals[1]}"))
    else:
        interval = bootstrap(pauses, cut_difference)
        result = verdict(interval, MARGIN_CUT, "of commands")
        if not any(marked(row, "cut_off") for side in grouped for key in pauses for row in cut_rows(side, key)):
            result += f": none seen, rates up to about {3 / min(totals):.0%} are not ruled out"
        goals.append(("commands cut off", signed(cut_difference(pauses)), interval, result))

    def heard_rows(side, key):
        return [row for row in side[key] if usable(row)]

    spoken = [key for key in keys if heard_rows(grouped[0], key) and heard_rows(grouped[1], key)]
    minutes = [sum(float(row["answer_s"]) for key in spoken for row in heard_rows(side, key)) / 60
               for side in grouped]

    def silence_difference(chosen):
        rates = []
        for side in grouped:
            rows = [row for key in chosen for row in heard_rows(side, key)]
            length = sum(float(row["answer_s"]) for row in rows) / 60
            if not length:
                return None
            rates.append(sum(map(silence_count, rows)) / length)
        return rates[0] - rates[1]

    if not spoken or min(minutes) < FEW_MINUTES:
        goals.append(("silences per minute", "-", None,
                      f"not decided: need {FEW_MINUTES:g} minute of answers for each device"))
    else:
        interval = bootstrap(spoken, silence_difference)
        result = "not decided" if interval is None else verdict(interval, MARGIN_SILENCES, "per minute")
        if not any(silence_count(row) for side in grouped for key in spoken for row in heard_rows(side, key)):
            result += f": none seen, rates up to about {3 / min(minutes):.1f} per minute are not ruled out"
        goals.append(("silences per minute", signed(silence_difference(spoken)), interval, result))
    goals.append(("reaction to the wake word", "-", None, "not decided: not read from sound"))

    lines += ["", "| goal | OpenDot minus stock | 95 % interval | result |", "|---|---|---|---|"]
    for label, value, interval, result in goals:
        lines.append(f"| {label} | {value} | {span(interval)} | {result or '-'} |")
    lines += ["", f"{len(keys)} commands were heard on both devices; "
              f"{len(set(grouped[0]) ^ set(grouped[1]))} on only one, which the goals leave out."]
    if len(keys) < PER_ROUND:
        lines.append(f"Only {len(keys)} commands, the procedure asks for {PER_ROUND}: read the results with care.")
    return "\n".join(lines)


def compare(args):
    print(compare_tables(load(args.ours), load(args.stock)))


def main(argv=None):
    parser = argparse.ArgumentParser(description="Compare how two voice devices answer (docs/echo-comparison.md)")
    commands = parser.add_subparsers(required=True)
    sub = commands.add_parser("make")
    sub.add_argument("--commands", required=True)
    sub.add_argument("--out", required=True)
    sub.add_argument("--seed", type=int, default=1)
    sub.add_argument("--gap", type=float, default=20.0)
    sub.add_argument("--repeat", type=int, default=1)
    sub.add_argument("--wake-ends")
    sub.set_defaults(run=make)
    sub = commands.add_parser("read")
    sub.add_argument("--session", required=True)
    sub.add_argument("--recording", required=True)
    sub.add_argument("--out", required=True)
    sub.set_defaults(run=read)
    sub = commands.add_parser("compare")
    sub.add_argument("--ours", nargs="+", required=True)
    sub.add_argument("--stock", nargs="+", required=True)
    sub.set_defaults(run=compare)
    args = parser.parse_args(argv)
    args.run(args)


if __name__ == "__main__":
    sys.exit(main())

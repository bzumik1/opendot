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
from pathlib import Path

RATES = (16000, 32000, 48000)
LOW_RATE = 8000
MARKER_S = 0.25
MARKER_HZ = (1000.0, 3000.0)
MARKER_PEAK = 16000
MARKER_SCORE = 0.15
MARKER_TO_WORD = 1.0
ATTEMPT_APART = 7.0
TAIL = 12.0
LEAD = 10.0
NOISE_S = 5.0
FRAME = 0.01
ABOVE_NOISE_DB = 10.0
HOLD = 4.0
WINDOW = 6.0
BEFORE = 4.0
SOUNDING_SHARE = 0.2
REVERB = 0.3
BLOCK = 10
Z = 1.6448536269514722
RESAMPLES = 4000
SOUNDS = ("alarm", "music", "answer", "announcement")
DISTANCES = ("1m", "3m")
LEVELS_DB = (0.0, -6.0, -12.0)
ARMS = (("opendot", "stop"), ("stock", "stop"), ("stock", "alexa-stop"))
MARGIN_RECALL = 0.05
LATENCY_P95 = 0.7
MARGIN_MEDIAN = 0.1
FEWEST_LATENCIES = 60
ENOUGH = 0.95
LEVEL_TOLERANCE_DB = 2.0
FALSE_STOPS = {
    "alarm-self": ("melody dismisses itself", 0.3, False),
    "alarm-speech": ("speech without the word dismisses a ringing timer", 0.5, True),
    "playback-self": ("played music or speech stops itself", 0.1, False),
    "room-speech": ("speech in the room stops the playback", 0.3, True),
}
COLUMNS = ["plan", "block", "trial", "device", "phrase", "sound", "distance", "level_db", "voice", "pair",
           "control", "status", "attempt", "latency_s", "latency_min_s"]
GOOD, BAD, OPEN = "at-least-as-good", "worse", "not enough data"


def fail(message):
    raise SystemExit(f"stop-comparison: {message}")


def read_wav(path):
    try:
        with wave.open(str(path), "rb") as stream:
            channels, width, rate = stream.getnchannels(), stream.getsampwidth(), stream.getframerate()
            data = stream.readframes(stream.getnframes())
    except (OSError, EOFError, wave.Error) as error:
        fail(f"cannot read {path}: {error}")
    if channels not in (1, 2) or width not in (2, 3):
        fail(f"{path}: need mono or stereo, 16 or 24 bit PCM")
    if rate not in RATES:
        fail(f"{path}: need 16, 32 or 48 kHz")
    if width == 3:
        narrow = bytearray(len(data) // 3 * 2)
        narrow[0::2] = data[1::3]
        narrow[1::2] = data[2::3]
        data = bytes(narrow)
    samples = array("h", data[:len(data) // 2 * 2])
    if sys.byteorder == "big":
        samples.byteswap()
    if channels == 2:
        samples = array("h", ((a + b) >> 1 for a, b in zip(samples[0::2], samples[1::2])))
    return rate, samples


def write_wav(path, rate, samples):
    data = array("h", samples)
    if sys.byteorder == "big":
        data.byteswap()
    with wave.open(str(path), "wb") as stream:
        stream.setnchannels(1)
        stream.setsampwidth(2)
        stream.setframerate(rate)
        stream.writeframes(data.tobytes())


def envelope(samples, rate):
    size = round(rate * FRAME)
    levels = []
    for start in range(0, len(samples) - size + 1, size):
        part = samples[start:start + size]
        mean = sum(part) / size
        levels.append(math.sqrt(max(sum(value * value for value in part) / size - mean * mean, 0.0)))
    return levels


def speech_bounds(samples, rate, path):
    levels = envelope(samples, rate)
    peak = max(levels, default=0.0)
    if peak < 100:
        fail(f"{path}: no speech found")
    spoken = [index for index, level in enumerate(levels) if level > peak * 10 ** (-30 / 20)]
    return spoken[0] * FRAME, (spoken[-1] + 1) * FRAME


def marker(rate):
    count = round(rate * MARKER_S)
    edge = count // 10
    low, high = MARKER_HZ
    out = array("h")
    for index in range(count):
        t = index / rate
        fade = min(1.0, index / edge, (count - 1 - index) / edge)
        phase = 2 * math.pi * (low * t + (high - low) * t * t / (2 * MARKER_S))
        out.append(round(MARKER_PEAK * fade * math.sin(phase)))
    return out


def decimate(samples, rate):
    step = rate // LOW_RATE
    return array("d", (sum(samples[i:i + step]) / step for i in range(0, len(samples) - step + 1, step)))


def fft(values, inverse=False):
    size = len(values)
    result = list(values)
    turned = 0
    for index in range(1, size):
        bit = size >> 1
        while turned & bit:
            turned ^= bit
            bit >>= 1
        turned |= bit
        if index < turned:
            result[index], result[turned] = result[turned], result[index]
    length = 2
    while length <= size:
        half = length // 2
        angle = (2 if inverse else -2) * math.pi / length
        twiddles = [cmath.exp(1j * angle * k) for k in range(half)]
        for start in range(0, size, length):
            for k, twiddle in enumerate(twiddles):
                a = result[start + k]
                b = result[start + k + half] * twiddle
                result[start + k] = a + b
                result[start + k + half] = a - b
        length *= 2
    return result


class Finder:
    def __init__(self, signal, rate):
        self.signal = signal
        self.template = decimate(marker(rate), rate)
        self.norm = math.sqrt(sum(value * value for value in self.template))
        self.cache = {}

    def spectrum(self, size):
        if size not in self.cache:
            padded = list(self.template) + [0.0] * (size - len(self.template))
            self.cache[size] = [value.conjugate() for value in fft(padded)]
        return self.cache[size]

    def best(self, start_s, end_s):
        first = max(0, round(start_s * LOW_RATE))
        last = min(len(self.signal) - len(self.template), round(end_s * LOW_RATE))
        if last < first:
            return None, 0.0
        part = list(self.signal[first:last + len(self.template)])
        size = 1
        while size < len(part):
            size *= 2
        padded = part + [0.0] * (size - len(part))
        product = [a * b for a, b in zip(fft(padded), self.spectrum(size))]
        correlation = fft(product, inverse=True)
        energy = [0.0]
        for value in part:
            energy.append(energy[-1] + value * value)
        width = len(self.template)
        best, score = None, 0.0
        for lag in range(last - first + 1):
            power = energy[lag + width] - energy[lag]
            if power <= width:
                continue
            here = abs(correlation[lag].real) / size / (self.norm * math.sqrt(power))
            if here > score:
                best, score = lag, here
        if best is None:
            return None, 0.0
        return (first + best) / LOW_RATE, score


def find_markers(signal, rate, expected):
    finder = Finder(signal, rate)
    found = []
    shift = None
    for planned in expected:
        at = None
        if shift is None:
            start = 0.0
            while start < len(signal) / LOW_RATE and start < planned + 120:
                candidate, score = finder.best(start, start + 3.5)
                if candidate is not None and score >= MARKER_SCORE:
                    later, better = finder.best(candidate - 0.3, candidate + 0.3)
                    at = later if better >= score else candidate
                    break
                start += 3.5
        else:
            candidate, score = finder.best(planned + shift - 1.5, planned + shift + 1.5)
            if candidate is not None and score >= MARKER_SCORE:
                at = candidate
        if at is not None:
            shift = at - planned
        found.append(at)
    return found


def digest(data):
    return hashlib.sha256(data).hexdigest()


def load_words(directory):
    voices = {}
    for path in sorted(Path(directory).iterdir()):
        if path.suffix.lower() != ".wav":
            continue
        for phrase in ("alexa-stop", "stop"):
            if path.stem.endswith("-" + phrase):
                voices.setdefault(path.stem[:-len(phrase) - 1], {})[phrase] = path
                break
        else:
            fail(f"{path.name}: name the files VOICE-stop.wav and VOICE-alexa-stop.wav")
    if not voices:
        fail(f"no WAV files in {directory}")
    missing = sorted(voice for voice, files in voices.items() if len(files) != 2)
    if missing:
        fail(f"these voices lack one of the two phrases: {', '.join(missing)}")
    words, rate = {}, None
    for voice, files in voices.items():
        for phrase, path in files.items():
            here, samples = read_wav(path)
            if rate is None:
                rate = here
            if here != rate:
                fail("all words need the same sample rate")
            start, end = speech_bounds(samples, rate, path)
            words[voice, phrase] = {"samples": samples, "start": start, "end": end,
                                    "sha256": digest(path.read_bytes())}
    return rate, sorted(voices), words


def scaled(samples, db):
    factor = 10 ** (db / 20)
    return array("h", (max(-32768, min(32767, round(value * factor))) for value in samples))


def make_cases(sounds, pairs, voices, draw):
    cells = [(distance, level) for distance in DISTANCES for level in LEVELS_DB]
    cases = []
    for sound in sounds:
        trials = []
        for number in range(pairs):
            distance, level = cells[number % len(cells)]
            trials.append({"pair": f"{sound}-{number + 1:04d}", "sound": sound, "distance": distance,
                           "level_db": level, "voice": voices[number // len(cells) % len(voices)]})
        cases.extend(trials)
    draw.shuffle(cases)
    return cases


def make_blocks(cases, draw):
    groups = {}
    for case in cases:
        groups.setdefault((case["sound"], case["distance"]), []).append(case)
    rounds = []
    for key in sorted(groups):
        trials = groups[key]
        rounds.extend(trials[i:i + BLOCK] for i in range(0, len(trials), BLOCK))
    draw.shuffle(rounds)
    blocks = []
    for trials in rounds:
        arms = list(ARMS)
        draw.shuffle(arms)
        for device, phrase in arms:
            listed = [dict(trial, control=False) for trial in trials]
            listed.insert(draw.randrange(len(listed) + 1), dict(trials[0], pair="", control=True))
            blocks.append({"device": device, "phrase": phrase, "sound": trials[0]["sound"],
                           "distance": trials[0]["distance"], "trials": listed})
    return blocks


def render(block, rate, words, prepare):
    track = array("h")
    mark = marker(rate)

    def until(seconds):
        track.extend([0] * max(0, round(seconds * rate) - len(track)))

    until(LEAD)
    for trial in block["trials"]:
        until(len(track) / rate + prepare)
        at = len(track) / rate
        track.extend(mark)
        word = words[trial["voice"], block["phrase"]]
        attempts = []
        for number in range(2):
            begin = at + MARKER_TO_WORD + number * ATTEMPT_APART
            until(begin)
            samples = scaled(word["samples"], trial["level_db"])
            if trial["control"]:
                samples = array("h", bytes(2 * len(samples)))
            track.extend(samples)
            attempts.append([round(begin + word["start"] - at, 3), round(begin + word["end"] - at, 3)])
        until(len(track) / rate + TAIL)
        trial["marker_s"] = round(at, 4)
        trial["attempts"] = attempts
    return track


def make(args):
    if args.pairs < 1 or args.prepare < BEFORE + 1:
        fail(f"--pairs needs at least 1 and --prepare at least {BEFORE + 1:g} seconds")
    rate, voices, words = load_words(args.words)
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    if (out / "plan.json").exists():
        fail(f"{out} already has a plan")
    draw = random.Random(args.seed)
    cases = make_cases(args.sounds, args.pairs, voices, draw)
    blocks = make_blocks(cases, draw)
    for number, block in enumerate(blocks):
        block["file"] = f"block-{number + 1:04d}.wav"
        write_wav(out / block["file"], rate, render(block, rate, words, args.prepare))
    plan = {"version": 1, "seed": args.seed, "sounds": args.sounds, "pairs_per_sound": args.pairs,
            "margins": {"recall": MARGIN_RECALL, "latency_p95_s": LATENCY_P95, "latency_median_s": MARGIN_MEDIAN},
            "voices": {voice: {phrase: words[voice, phrase]["sha256"] for _, phrase in ARMS} for voice in voices},
            "rate": rate, "blocks": blocks}
    (out / "plan.json").write_text(json.dumps(plan, indent=1) + "\n")
    calibration = array("h")
    for _ in range(20):
        calibration.extend(words[voices[0], "stop"]["samples"])
        calibration.extend([0] * (rate // 2))
    write_wav(out / "calibration.wav", rate, calibration)
    listed = [f"{b['file']}  {b['device']:7}  {b['phrase']:10}  {b['sound']:12}  {b['distance']}" for b in blocks]
    (out / "order.txt").write_text("\n".join(listed) + "\n")
    seconds = sum(t["attempts"][1][1] + TAIL + args.prepare for b in blocks for t in b["trials"])
    print(f"{out}: {len(blocks)} blocks, about {seconds / 3600:.1f} hours; follow order.txt")


def load_plan(path):
    data = Path(path).read_bytes()
    plan = json.loads(data)
    if plan.get("version") != 1:
        fail("unknown plan file")
    return plan, digest(data)[:16]


def quiet_from(levels, threshold, start, words):
    hold = round(HOLD / FRAME)
    masked = [(round(a / FRAME), round((b + REVERB) / FRAME)) for a, b in words]
    last_loud = round(start / FRAME)
    quiet = 0
    for index in range(last_loud, len(levels)):
        if levels[index] > threshold and not any(a <= index < b for a, b in masked):
            last_loud, quiet = index + 1, 0
        else:
            quiet += 1
            if quiet >= hold:
                return last_loud * FRAME
    return None


def judge(levels, threshold, at, attempts):
    first = max(0, round((at - BEFORE) / FRAME))
    before = levels[first:max(first, round(at / FRAME))]
    recent = before[-round((HOLD - MARKER_TO_WORD) / FRAME):]
    if not before or sum(level > threshold for level in before) / len(before) < SOUNDING_SHARE \
            or all(level <= threshold for level in recent):
        return "silent_before", "", "", ""
    if round((at + attempts[-1][1] + WINDOW + HOLD) / FRAME) > len(levels):
        return "incomplete", "", "", ""
    words = [(at + a, at + b) for a, b in attempts]
    for number, (begin, end) in enumerate(words):
        limit = words[number + 1][0] if number + 1 < len(words) else end + WINDOW
        stop = quiet_from(levels, threshold, begin, words)
        if stop is None or stop > min(limit, end + WINDOW):
            continue
        if stop > begin + FRAME:
            latency = f"{stop - end:.3f}"
            return "stopped", str(number + 1), latency, latency
        since = max(at + MARKER_S + REVERB, begin - (MARKER_TO_WORD - MARKER_S - REVERB))
        if all(level <= threshold for level in levels[round(since / FRAME):round(begin / FRAME)]):
            return ("silent_before" if number == 0 else "not_stopped"), "", "", ""
        return "stopped", str(number + 1), f"{REVERB:.3f}", f"{begin - end:.3f}"
    return "not_stopped", "", "", ""


def read_block(plan, identity, block, recording):
    rate, samples = read_wav(recording)
    levels = envelope(samples, rate)
    if len(levels) < NOISE_S / FRAME:
        fail(f"{recording}: too short")
    noise = statistics.median(levels[:round(NOISE_S / FRAME)])
    threshold = max(noise, 1.0) * 10 ** (ABOVE_NOISE_DB / 20)
    found = find_markers(decimate(samples, rate), rate, [trial["marker_s"] for trial in block["trials"]])
    rows = []
    for number, (trial, at) in enumerate(zip(block["trials"], found)):
        status, attempt, latency, least = ("not_found", "", "", "") if at is None else \
            judge(levels, threshold, at, trial["attempts"])
        rows.append({"plan": identity, "block": block["file"], "trial": number + 1, "device": block["device"],
                     "phrase": block["phrase"], "sound": trial["sound"], "distance": trial["distance"],
                     "level_db": trial["level_db"], "voice": trial["voice"], "pair": trial["pair"],
                     "control": int(trial["control"]), "status": status, "attempt": attempt,
                     "latency_s": latency, "latency_min_s": least})
    return rows


def read(args):
    plan, identity = load_plan(args.plan)
    if Path(args.out).exists():
        fail(f"{args.out} exists")
    rows, missing = [], 0
    for block in plan["blocks"]:
        recording = Path(args.recordings) / block["file"]
        if not recording.is_file():
            missing += 1
            continue
        rows.extend(read_block(plan, identity, block, recording))
    with open(args.out, "x", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(stream, COLUMNS)
        writer.writeheader()
        writer.writerows(rows)
    counts = {}
    for row in rows:
        counts[row["status"]] = counts.get(row["status"], 0) + 1
    summary = ", ".join(f"{count} {status}" for status, count in sorted(counts.items())) or "nothing"
    print(f"{args.out}: {summary}; {missing} blocks have no recording")


def tango_bound(only_ours, only_stock, pairs, sign):
    estimate = (only_ours - only_stock) / pairs

    def score(delta):
        a = 2 * pairs
        b = -only_ours - only_stock + (2 * pairs - only_ours + only_stock) * delta
        c = -only_stock * delta * (1 - delta)
        q = (math.sqrt(max(b * b - 4 * a * c, 0.0)) - b) / (2 * a)
        variance = pairs * (2 * q + delta * (1 - delta))
        gap = only_ours - only_stock - pairs * delta
        if variance <= 1e-12:
            return 0.0 if abs(gap) < 1e-9 else math.copysign(math.inf, gap)
        return gap / math.sqrt(variance)

    inside, outside = estimate, float(sign)
    for _ in range(60):
        middle = (inside + outside) / 2
        if abs(score(middle)) <= Z:
            inside = middle
        else:
            outside = middle
    return inside


def binomial_below(count, pairs, share):
    total, term = 0.0, (1 - share) ** pairs
    for k in range(count):
        total += term
        term *= (pairs - k) / (k + 1) * share / (1 - share)
    return total


def p95_limits(values):
    ordered = sorted(values)
    count = len(ordered)
    upper = next((ordered[k - 1] for k in range(1, count + 1) if binomial_below(k, count, 0.95) >= 0.95), None)
    lower = next((ordered[k - 1] for k in range(count, 0, -1) if binomial_below(k, count, 0.95) <= 0.05), None)
    return lower, upper


def poisson_at_most(events, mean):
    term = total = math.exp(-mean)
    for k in range(1, events + 1):
        term *= mean / k
        total += term
    return total


def poisson_limits(events):
    def solve(count, target):
        low, high = 0.0, 10.0 * count + 50
        for _ in range(60):
            middle = (low + high) / 2
            if poisson_at_most(count, middle) > target:
                low = middle
            else:
                high = middle
        return low

    return (solve(events - 1, 0.95) if events else 0.0), solve(events, 0.05)


def pair_up(rows, sound, phrase, within):
    def hits(device, wanted):
        return {row["pair"]: row for row in rows
                if row["sound"] == sound and row["device"] == device and row["phrase"] == wanted
                and row["control"] == "0" and row["status"] in ("stopped", "not_stopped")}

    ours, stock = hits("opendot", "stop"), hits("stock", phrase)

    def success(row):
        return row["status"] == "stopped" and int(row["attempt"]) <= within

    return [(success(ours[key]), success(stock[key]), ours[key], stock[key])
            for key in sorted(set(ours) & set(stock))]


def recall_line(rows, sound, within, planned):
    both = {phrase: pair_up(rows, sound, phrase, within) for phrase in ("stop", "alexa-stop")}
    short = [phrase for phrase, pairs in both.items() if len(pairs) < ENOUGH * planned]
    if short:
        counts = ", ".join(f"{len(both[p])} of {planned} with stock \"{p}\"" for p in short)
        return None, f"{OPEN}: valid pairs {counts}"
    best = max(both, key=lambda phrase: sum(s for _, s, _, _ in both[phrase]) / len(both[phrase]))
    pairs = both[best]
    count = len(pairs)
    only_ours = sum(o and not s for o, s, _, _ in pairs)
    only_stock = sum(s and not o for o, s, _, _ in pairs)
    low = tango_bound(only_ours, only_stock, count, -1)
    high = tango_bound(only_ours, only_stock, count, 1)
    result = GOOD if low > -MARGIN_RECALL else BAD if high < -MARGIN_RECALL else OPEN
    text = (f"{sum(o for o, _, _, _ in pairs)}/{count} | {sum(s for _, s, _, _ in pairs)}/{count} "
            f"(\"{best}\") | {100 * (only_ours - only_stock) / count:+.1f} ({100 * low:+.1f} to {100 * high:+.1f})")
    return (text, best), result


def latency_lines(rows, sound, phrase, planned):
    pairs = pair_up(rows, sound, phrase, 2)
    if len(pairs) < ENOUGH * planned:
        short = f"{OPEN}: {len(pairs)} of {planned} valid pairs"
        return [("95th percentile", "-", short), ("median against stock", "-", short)]
    stopped = [row for row in rows
               if row["sound"] == sound and row["device"] == "opendot" and row["control"] == "0"
               and row["status"] == "stopped"]
    ours = [float(row["latency_s"]) for row in stopped]
    out = []
    upper = p95_limits(ours)[1]
    lower = p95_limits([float(row["latency_min_s"]) for row in stopped])[0]
    if len(ours) < FEWEST_LATENCIES or upper is None:
        out.append(("95th percentile", "-", f"{OPEN}: {len(ours)} stops, need {FEWEST_LATENCIES}"))
    else:
        result = GOOD if upper <= LATENCY_P95 else BAD if lower is not None and lower > LATENCY_P95 else OPEN
        value = sorted(ours)[math.ceil(0.95 * len(ours)) - 1]
        out.append(("95th percentile", f"{value:.2f} s, upper limit {upper:.2f} s", result))
    both = [(o, s) for a, b, o, s in pairs if a and b]
    if len(both) < FEWEST_LATENCIES:
        out.append(("median against stock", "-",
                    f"{OPEN}: {len(both)} pairs stopped by both, need {FEWEST_LATENCIES}"))
    else:
        least = [float(o["latency_min_s"]) - float(s["latency_s"]) for o, s in both]
        most = [float(o["latency_s"]) - float(s["latency_min_s"]) for o, s in both]
        low, high = median_limits(least)[0], median_limits(most)[1]
        result = GOOD if high <= MARGIN_MEDIAN else BAD if low > MARGIN_MEDIAN else OPEN
        middle = statistics.median(float(o["latency_s"]) - float(s["latency_s"]) for o, s in both)
        out.append(("median against stock", f"{middle:+.2f} s ({low:+.2f} to {high:+.2f})", result))
    return out


def median_limits(values):
    draw = random.Random(20261227)
    medians = sorted(statistics.median(draw.choices(values, k=len(values))) for _ in range(RESAMPLES))
    return medians[int(0.05 * RESAMPLES)], medians[int(0.95 * RESAMPLES) - 1]


def comparable(levels, sound):
    try:
        ours = float(levels["opendot"][sound])
        stock = float(levels["stock"][sound])
        float(levels["word"])
    except (KeyError, TypeError, ValueError):
        return f"not comparable: no measured level of the word and of the {sound} on both devices"
    if abs(ours - stock) > LEVEL_TOLERANCE_DB:
        return f"not comparable: the {sound} is at {ours:g} dB on OpenDot and {stock:g} dB on stock"
    return ""


def false_stop_lines(path):
    totals = {}
    if path:
        with open(path, newline="", encoding="utf-8-sig") as stream:
            reader = csv.DictReader(stream)
            if not {"device", "kind", "hours", "stops"} <= set(reader.fieldnames or []):
                fail(f"{path}: need the columns device, kind, hours, stops")
            for row in reader:
                if row["device"] not in ("opendot", "stock") or row["kind"] not in FALSE_STOPS:
                    fail(f"{path}: unknown device or kind {row['device']!r} {row['kind']!r}")
                try:
                    hours, stops = float(row["hours"]), int(row["stops"])
                except ValueError:
                    fail(f"{path}: hours and stops must be numbers")
                if not hours > 0 or stops < 0 or not math.isfinite(hours):
                    fail(f"{path}: hours must be above zero and stops not below zero")
                total = totals.setdefault((row["device"], row["kind"]), [0.0, 0])
                total[0] += hours
                total[1] += stops
    lines = ["| false stops | OpenDot per hour | stock per hour | limit | result |", "|---|---|---|---|---|"]
    for kind, (label, margin, relative) in FALSE_STOPS.items():
        cells = []
        for device in ("opendot", "stock"):
            total = totals.get((device, kind))
            cells.append(f"{total[1] / total[0]:.2f} ({total[1]} in {total[0]:g} h)" if total else "-")
        ours, stock = totals.get(("opendot", kind)), totals.get(("stock", kind))
        if not ours or relative and not stock:
            result = f"{OPEN}: no hours logged"
        else:
            low, high = (limit / ours[0] for limit in poisson_limits(ours[1]))
            if relative:
                stock_low, stock_high = (limit / stock[0] for limit in poisson_limits(stock[1]))
                low, high = low - stock_high, high - stock_low
            result = GOOD if high <= margin + 0.005 else BAD if low > margin else OPEN
        cells.append(f"{'difference ' if relative else ''}{margin:g}")
        lines.append(f"| {label} | {cells[0]} | {cells[1]} | {cells[2]} | {result} |")
    return lines


def report(plan, identity, rows, levels, false_stops):
    for row in rows:
        if row["plan"] != identity:
            fail("a result row belongs to another plan")
    seen = set()
    for row in rows:
        key = row["block"], row["trial"]
        if key in seen:
            fail(f"{row['block']} trial {row['trial']} is in the results twice")
        seen.add(key)
    planned = plan["pairs_per_sound"]
    lines = [f"Plan {identity}, seed {plan['seed']}, {planned} pairs per sound.", "",
             "| sound | measure | OpenDot | stock | difference in points (90 % interval) | result |",
             "|---|---|---|---|---|---|"]
    latency = ["", "| sound | latency from the end of the word to silence | value | result |", "|---|---|---|---|"]
    checks = []
    for sound in plan["sounds"]:
        unequal = comparable(levels, sound)
        controls = [row for row in rows if row["sound"] == sound and row["control"] == "1"]
        alone = sum(row["status"] == "stopped" for row in controls)
        invalid = unequal or (f"{OPEN}: the {sound} ended on its own in {alone} trials without a word"
                              if alone else "")
        best = "alexa-stop"
        for label, within in (("first attempt", 1), ("one of two attempts", 2)):
            found, result = recall_line(rows, sound, within, planned)
            if found:
                text, best = found
            else:
                text = "- | - | -"
            lines.append(f"| {sound} | {label} | {text} | {invalid or result} |")
        for label, value, result in latency_lines(rows, sound, best, planned):
            latency.append(f"| {sound} | {label} | {value} | {invalid or result} |")
        statuses = {}
        for row in rows:
            if row["sound"] == sound:
                statuses[row["status"]] = statuses.get(row["status"], 0) + 1
        checks.append(f"{sound}: " + (", ".join(f"{n} {s}" for s, n in sorted(statuses.items())) or "no trials")
                      + f"; {alone} of {len(controls)} trials without a word ended on their own.")
    return "\n".join(lines + latency + [""] + false_stop_lines(false_stops) + [""] + checks)


def compare(args):
    plan, identity = load_plan(args.plan)
    rows = []
    for path in args.results:
        with open(path, newline="", encoding="utf-8-sig") as stream:
            reader = csv.DictReader(stream)
            if reader.fieldnames != COLUMNS:
                fail(f"{path}: not a CSV written by read")
            rows.extend(reader)
    levels = json.loads(Path(args.levels).read_text()) if args.levels else {}
    print(report(plan, identity, rows, levels, args.false_stops))


def main(argv=None):
    parser = argparse.ArgumentParser(description="Compare how two devices obey \"stop\" (docs/stop-comparison.md)")
    commands = parser.add_subparsers(required=True)
    sub = commands.add_parser("make")
    sub.add_argument("--words", required=True)
    sub.add_argument("--out", required=True)
    sub.add_argument("--seed", type=int, default=1)
    sub.add_argument("--pairs", type=int, default=200)
    sub.add_argument("--sounds", nargs="+", choices=SOUNDS, default=list(SOUNDS))
    sub.add_argument("--prepare", type=float, default=30.0)
    sub.set_defaults(run=make)
    sub = commands.add_parser("read")
    sub.add_argument("--plan", required=True)
    sub.add_argument("--recordings", required=True)
    sub.add_argument("--out", required=True)
    sub.set_defaults(run=read)
    sub = commands.add_parser("compare")
    sub.add_argument("--plan", required=True)
    sub.add_argument("--results", nargs="+", required=True)
    sub.add_argument("--levels")
    sub.add_argument("--false-stops")
    sub.set_defaults(run=compare)
    args = parser.parse_args(argv)
    args.run(args)


if __name__ == "__main__":
    sys.exit(main())

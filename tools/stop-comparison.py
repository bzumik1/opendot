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
from itertools import accumulate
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
SEED = 20261227
FEWEST_VOICES = 8
SOUNDS = ("alarm", "music", "answer", "announcement")
DISTANCES = ("1m", "3m")
LEVELS_DB = (0.0, -6.0, -12.0)
ARMS = (("opendot", "stop"), ("stock", "stop"), ("stock", "alexa-stop"))
MARGIN_RECALL = 0.05
LATENCY_P95 = 0.7
MARGIN_MEDIAN = 0.1
FEWEST_LATENCIES = 60
LONGEST_WORD = round(ATTEMPT_APART - HOLD - LATENCY_P95, 1)
CLOCK_STEP = 0.0015
ENOUGH = 0.95
LEVEL_TOLERANCE_DB = 2.0
FALSE_STOPS = {
    "alarm-self": ("melody dismisses itself", 0.3, False, 10, True),
    "alarm-speech": ("speech without the word dismisses a ringing timer", 0.5, True, 6, False),
    "playback-self": ("played music or speech stops itself", 0.1, False, 30, True),
    "room-speech": ("speech in the room stops the playback", 0.3, True, 10, False),
}
VALID = ("stopped", "not_stopped")
STATUSES = VALID + ("silent_before", "attempt_unclear", "incomplete", "not_found")
COLUMNS = ["plan", "block", "trial", "device", "phrase", "sound", "distance", "level_db", "voice", "pair",
           "control", "status", "attempt", "latency_s", "latency_min_s"]
GOOD, BAD, OPEN, MISSED = "at-least-as-good", "worse", "not enough data", "target missed"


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
    shift, last = None, -math.inf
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
        if at is not None and at < last + MARKER_S:
            at = None
        if at is not None:
            shift, last = at - planned, at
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
                voice = path.stem[:-len(phrase) - 1]
                if phrase in voices.setdefault(voice, {}):
                    fail(f"two files for {voice}-{phrase}")
                voices[voice][phrase] = path
                break
        else:
            fail(f"{path.name}: name the files VOICE-stop.wav and VOICE-alexa-stop.wav")
    if not voices:
        fail(f"no WAV files in {directory}")
    missing = sorted(voice for voice, files in voices.items() if len(files) != 2)
    if missing:
        fail(f"these voices lack one of the two phrases: {', '.join(missing)}")
    words, rate, heard = {}, None, {}
    for voice, files in voices.items():
        for phrase, path in files.items():
            here, samples = read_wav(path)
            if rate is None:
                rate = here
            if here != rate:
                fail("all words need the same sample rate")
            same = heard.setdefault(digest(samples.tobytes()), path.name)
            if same != path.name:
                fail(f"{same} and {path.name} are the same recording")
            start, end = speech_bounds(samples, rate, path)
            if end - start > LONGEST_WORD + CLOCK_STEP or len(samples) / rate > ATTEMPT_APART:
                fail(f"{path.name}: the word may last {LONGEST_WORD:g} s and the file {ATTEMPT_APART:g} s; "
                     "with more no stop after the first word can be shown")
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


def margins():
    return {"recall": MARGIN_RECALL, "latency_p95_s": LATENCY_P95, "latency_median_s": MARGIN_MEDIAN}


def make(args):
    if args.pairs < 1 or args.prepare < BEFORE + 1:
        fail(f"--pairs needs at least 1 and --prepare at least {BEFORE + 1:g} seconds")
    if len(set(args.sounds)) != len(args.sounds):
        fail(f"--sounds names a sound twice: {' '.join(args.sounds)}")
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
            "margins": margins(),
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


def need(condition, problem):
    if not condition:
        fail(f"bad plan: {problem}")


def number(value):
    return type(value) in (int, float) and math.isfinite(value)


def distinct(pairs):
    found = dict(pairs)
    if len(found) != len(pairs):
        raise ValueError("a name is there twice")
    return found


def parse(data):
    return json.loads(data, object_pairs_hook=distinct)


def check_voices(voices):
    need(isinstance(voices, dict) and voices, "no voices")
    seen = set()
    for voice, files in voices.items():
        need(isinstance(files, dict) and set(files) == {phrase for _, phrase in ARMS},
             f"voice {voice} needs the hash of both phrases")
        for value in files.values():
            need(isinstance(value, str) and len(value) == 64 and set(value) <= set("0123456789abcdef"),
                 f"voice {voice}: bad hash")
            need(value not in seen, f"voice {voice} shares a recording")
            seen.add(value)


def check_times(block, spans, name):
    free = LEAD
    for index, trial in enumerate(block["trials"]):
        where = f"{name} trial {index + 1}"
        (a1, b1), (a2, b2) = trial["attempts"]
        need(trial["marker_s"] >= free + BEFORE + 1 - CLOCK_STEP, f"{where} begins before the last one is over")
        need(a1 >= MARKER_TO_WORD - CLOCK_STEP and b1 - a1 <= LONGEST_WORD + 2 * CLOCK_STEP
             and abs(a2 - a1 - ATTEMPT_APART) <= CLOCK_STEP and abs(b2 - b1 - ATTEMPT_APART) <= CLOCK_STEP,
             f"{where}: these are not the times of a word played twice")
        known = spans.setdefault((trial["voice"], block["phrase"]), trial["attempts"])
        need(all(abs(x - y) <= CLOCK_STEP for one, two in zip(known, trial["attempts"]) for x, y in zip(one, two)),
             f"{where}: one word has different times")
        free = trial["marker_s"] + b2 + TAIL


def check_trial(plan, block, trial, where):
    need(type(trial["control"]) is bool, f"{where}: control must be true or false")
    need(trial["sound"] == block["sound"] and trial["distance"] == block["distance"],
         f"{where}: sound or distance differs from the block")
    need(number(trial["level_db"]) and trial["level_db"] in LEVELS_DB, f"{where}: unknown level")
    need(trial["voice"] in plan["voices"], f"{where}: unknown voice")
    need(number(trial["marker_s"]) and trial["marker_s"] >= 0, f"{where}: bad marker time")
    spans = trial["attempts"]
    need(len(spans) == 2 and all(len(span) == 2 and all(map(number, span)) for span in spans)
         and 0 < spans[0][0] < spans[0][1] < spans[1][0] < spans[1][1], f"{where}: bad attempt times")
    need(trial["pair"] == "" if trial["control"] else isinstance(trial["pair"], str) and trial["pair"],
         f"{where}: a pair name belongs to every trial with a word and to no other")


def check_plan(plan):
    need(isinstance(plan, dict) and plan.get("version") == 1, "unknown plan file")
    sounds, count = plan["sounds"], plan["pairs_per_sound"]
    need(isinstance(sounds, list) and sounds and all(sound in SOUNDS for sound in sounds)
         and len(set(sounds)) == len(sounds), "sounds must be a list of different sounds")
    need(type(count) is int and count >= 1, "pairs_per_sound must be a whole number above zero")
    need(type(plan["seed"]) is int and plan["rate"] in RATES, "bad seed or sample rate")
    need(plan["margins"] == margins(), "the margins differ from those of this tool")
    check_voices(plan["voices"])
    need(isinstance(plan["blocks"], list) and plan["blocks"], "no blocks")
    files, pairs, spans = set(), {}, {}
    for block in plan["blocks"]:
        name = block["file"]
        need(isinstance(name, str) and name and Path(name).name == name and name not in files,
             f"block file {name!r} is not a file name of its own")
        files.add(name)
        arm = block["device"], block["phrase"]
        need(arm in ARMS and block["sound"] in sounds and block["distance"] in DISTANCES,
             f"{name}: unknown device, phrase, sound or distance")
        need(sum(trial["control"] is True for trial in block["trials"]) == 1,
             f"{name}: needs exactly one trial without a word")
        for index, trial in enumerate(block["trials"]):
            check_trial(plan, block, trial, f"{name} trial {index + 1}")
            if trial["control"]:
                continue
            arms = pairs.setdefault(trial["pair"], {})
            need(arm not in arms, f"pair {trial['pair']} is twice on {arm[0]} \"{arm[1]}\"")
            arms[arm] = trial["sound"], trial["distance"], trial["level_db"], trial["voice"]
        check_times(block, spans, name)
    for pair, arms in pairs.items():
        need(len(arms) == len(ARMS), f"pair {pair} is not on every device and phrase")
        need(len(set(arms.values())) == 1, f"pair {pair} differs between its trials")
    for sound in sounds:
        here = sum(next(iter(arms.values()))[0] == sound for arms in pairs.values())
        need(here == count, f"{here} pairs of the {sound}, declared are {count}")


def load_plan(path):
    try:
        data = Path(path).read_bytes()
        plan = parse(data)
        check_plan(plan)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        fail(f"cannot use the plan {path}: {type(error).__name__} {error}")
    return plan, digest(data)[:16]


def quiet_from(levels, threshold, start, words):
    hold = round(HOLD / FRAME)
    masked = [(round(a / FRAME), round((b + REVERB) / FRAME)) for a, b in words]
    last_loud = round(start / FRAME)
    quiet = 0
    for index in range(last_loud, len(levels)):
        if any(a <= index < b for a, b in masked):
            quiet = 0
            continue
        if levels[index] > threshold:
            last_loud, quiet = index + 1, 0
        else:
            quiet += 1
            if quiet >= hold:
                return last_loud, index + 1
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
        found = quiet_from(levels, threshold, begin, words)
        if found is None:
            continue
        if number + 1 < len(words):
            following = round(words[number + 1][0] / FRAME)
            if found[0] >= following:
                continue
            if found[1] > following:
                return "attempt_unclear", "", "", ""
        stop = found[0] * FRAME
        if stop > end + WINDOW:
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


def binomial_cdf(pairs, share):
    def term(k):
        return math.exp(math.lgamma(pairs + 1) - math.lgamma(k + 1) - math.lgamma(pairs - k + 1)
                        + k * math.log(share) + (pairs - k) * math.log1p(-share))

    return list(accumulate(term(k) for k in range(pairs)))


def p95_limits(values):
    ordered = sorted(values)
    count = len(ordered)
    below = binomial_cdf(count, 0.95)
    upper = next((ordered[k] for k in range(count) if below[k] >= 0.95), None)
    lower = next((ordered[k] for k in range(count - 1, -1, -1) if below[k] <= 0.05), None)
    return lower, upper


def poisson_at_most(events, mean):
    if mean <= 0:
        return 1.0
    log_mean = math.log(mean)
    return math.fsum(math.exp(k * log_mean - mean - math.lgamma(k + 1)) for k in range(events + 1))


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


def planned_pairs(plan, sound):
    return {trial["pair"]: trial["voice"] for block in plan["blocks"] for trial in block["trials"]
            if trial["sound"] == sound and not trial["control"]}


def possible(attempts, index, latency, least):
    start, end = attempts[index]
    longest = WINDOW
    if index + 1 < len(attempts):
        longest = min(longest, attempts[index + 1][0] + FRAME / 2 - HOLD - end)
    if latency == REVERB and abs(least - (start - end)) <= CLOCK_STEP:
        return True
    return latency == least and REVERB + FRAME / 2 - CLOCK_STEP <= latency <= longest + CLOCK_STEP


def check_rows(plan, identity, rows):
    trials = {(block["file"], str(number + 1)): (block, trial)
              for block in plan["blocks"] for number, trial in enumerate(block["trials"])}
    seen = set()
    for row in rows:
        if row["plan"] != identity:
            fail("a result row belongs to another plan")
        key = row["block"], row["trial"]
        where = f"{key[0]} trial {key[1]}"
        if key in seen:
            fail(f"{where} is in the results twice")
        seen.add(key)
        if key not in trials:
            fail(f"{where} is not in the plan")
        block, trial = trials[key]
        wanted = {"device": block["device"], "phrase": block["phrase"], "sound": trial["sound"],
                  "distance": trial["distance"], "voice": trial["voice"], "pair": trial["pair"],
                  "control": str(int(trial["control"]))}
        wrong = [name for name, value in wanted.items() if row[name] != value]
        try:
            if float(row["level_db"]) != trial["level_db"]:
                wrong.append("level_db")
        except (TypeError, ValueError):
            wrong.append("level_db")
        if wrong:
            fail(f"{where}: {', '.join(wrong)} differs from the plan")
        if row["status"] not in STATUSES:
            fail(f"{where}: unknown status {row['status']!r}")
        if row["status"] != "stopped":
            if any(row[name] != "" for name in ("attempt", "latency_s", "latency_min_s")):
                fail(f"{where}: attempt and latencies must be empty when the status is {row['status']}")
            continue
        if row["attempt"] not in ("1", "2"):
            fail(f"{where}: attempt must be 1 or 2, not {row['attempt']!r}")
        try:
            latency, least = float(row["latency_s"]), float(row["latency_min_s"])
        except (TypeError, ValueError):
            fail(f"{where}: a stop needs latency_s and latency_min_s")
        if not math.isfinite(latency) or not math.isfinite(least) or least > latency:
            fail(f"{where}: the latencies must be finite, latency_min_s not above latency_s")
        if not possible(trial["attempts"], int(row["attempt"]) - 1, latency, least):
            fail(f"{where}: read cannot give a latency from {least:g} to {latency:g} s after attempt {row['attempt']}")


def arm_rows(rows, sound, device, phrase):
    return {row["pair"]: row for row in rows
            if row["sound"] == sound and row["device"] == device and row["phrase"] == phrase
            and row["control"] == "0" and row["status"] in VALID}


def pair_up(rows, sound, phrase, within):
    ours, stock = arm_rows(rows, sound, "opendot", "stop"), arm_rows(rows, sound, "stock", phrase)

    def success(row):
        return row["status"] == "stopped" and int(row["attempt"]) <= within

    return {key: (success(ours[key]), success(stock[key]), ours[key], stock[key])
            for key in sorted(set(ours) & set(stock))}


def percentile_95(values):
    return sorted(values)[math.ceil(0.95 * len(values)) - 1]


def mean(values):
    return sum(values) / len(values)


def voice_limits(values, statistic):
    groups = {}
    for voice, value in values:
        groups.setdefault(voice, []).append(value)
    names = sorted(groups)
    draw = random.Random(SEED)
    results = sorted(statistic([value for name in draw.choices(names, k=len(names)) for value in groups[name]])
                     for _ in range(RESAMPLES))
    return results[int(0.05 * RESAMPLES)], results[int(0.95 * RESAMPLES) - 1]


def recall_bounds(outcomes):
    count = len(outcomes)
    only_ours = sum(o and not s for _, o, s in outcomes)
    only_stock = sum(s and not o for _, o, s in outcomes)
    low, high = voice_limits([(voice, o - s) for voice, o, s in outcomes], mean)
    return (min(low, tango_bound(only_ours, only_stock, count, -1)),
            max(high, tango_bound(only_ours, only_stock, count, 1)))


def recall_line(rows, sound, within, planned):
    both = {phrase: pair_up(rows, sound, phrase, within) for phrase in ("stop", "alexa-stop")}
    short = [phrase for phrase, pairs in both.items() if not pairs or len(pairs) < ENOUGH * len(planned)]
    if short:
        counts = ", ".join(f"{len(both[p])} of {len(planned)} with stock \"{p}\"" for p in short)
        return None, f"{OPEN}: valid pairs {counts}"
    best = max(both, key=lambda phrase: mean([s for _, s, _, _ in both[phrase].values()]))
    pairs = both[best]
    count = len(pairs)
    observed = [(planned[key], o, s) for key, (o, s, _, _) in pairs.items()]
    ours, stock = sum(o for _, o, _ in observed), sum(s for _, _, s in observed)
    voices = min(len({planned[key] for key in found}) for found in both.values())
    if voices < FEWEST_VOICES:
        return (f"{ours}/{count} | {stock}/{count} (\"{best}\") | -", best), \
            f"{OPEN}: {voices} voices, need {FEWEST_VOICES}"

    def filled(phrase, ours_missing):
        return [(voice, *(both[phrase][key][:2] if key in both[phrase] else (ours_missing, not ours_missing)))
                for key, voice in planned.items()]

    low, high = recall_bounds(observed)
    if all(recall_bounds(filled(phrase, False))[0] > -MARGIN_RECALL for phrase in both):
        result = GOOD
    elif recall_bounds(filled(best, True))[1] < -MARGIN_RECALL:
        result = BAD
    else:
        result = OPEN
    text = (f"{ours}/{count} | {stock}/{count} (\"{best}\") | {100 * (ours - stock) / count:+.1f} "
            f"({100 * low:+.1f} to {100 * high:+.1f})")
    return (text, best), result


def latency_lines(rows, sound, phrase, planned):
    pairs = pair_up(rows, sound, phrase, 2)
    if not pairs or len(pairs) < ENOUGH * len(planned):
        short = f"{OPEN}: {len(pairs)} of {len(planned)} valid pairs"
        return [("95th percentile", "-", short), ("median against stock", "-", short)]
    ours = arm_rows(rows, sound, "opendot", "stop")
    stopped = {key: row for key, row in ours.items() if row["status"] == "stopped"}
    out = []
    voices = len({planned[key] for key in stopped})
    if len(stopped) < FEWEST_LATENCIES or voices < FEWEST_VOICES:
        out.append(("95th percentile", "-",
                    f"{OPEN}: {len(stopped)} stops of {voices} voices, need {FEWEST_LATENCIES} of {FEWEST_VOICES}"))
    else:
        most = [(voice, float(stopped[key]["latency_s"]) if key in stopped else math.inf)
                for key, voice in planned.items()]
        least = [(planned[key], float(row["latency_min_s"])) for key, row in stopped.items()]
        least += [(voice, -math.inf) for key, voice in planned.items() if key not in ours]
        upper = max(p95_limits([value for _, value in most])[1], voice_limits(most, percentile_95)[1])
        lower = min(p95_limits([value for _, value in least])[0], voice_limits(least, percentile_95)[0])
        result = GOOD if upper <= LATENCY_P95 else BAD if lower > LATENCY_P95 else OPEN
        value = percentile_95([float(row["latency_s"]) for row in stopped.values()])
        limit = f"{upper:.2f} s" if math.isfinite(upper) else \
            f"none, {len(planned) - len(stopped)} of {len(planned)} trials without a stop"
        out.append(("95th percentile", f"{value:.2f} s, upper limit {limit}", result))
    both = {key: (o, s) for key, (a, b, o, s) in pairs.items() if a and b}
    voices = len({planned[key] for key in both})
    label = "median minus stock's median"
    if len(both) < FEWEST_LATENCIES or voices < FEWEST_VOICES:
        out.append((label, "-", f"{OPEN}: {len(both)} pairs stopped by both, of {voices} voices, "
                                f"need {FEWEST_LATENCIES} of {FEWEST_VOICES}"))
    else:
        most, least = [], []
        for key, voice in planned.items():
            a, b, o, s = pairs.get(key, (False, False, None, None))
            most.append((voice, (float(o["latency_s"]) if a else math.inf,
                                 float(s["latency_min_s"]) if b else -math.inf)))
            least.append((voice, (float(o["latency_min_s"]) if a else -math.inf,
                                  float(s["latency_s"]) if b else math.inf)))
        high = max(pair_limits([v for _, v in most], median_gap)[1], voice_limits(most, median_gap)[1])
        low = min(pair_limits([v for _, v in least], median_gap)[0], voice_limits(least, median_gap)[0])
        margin = 1000 * MARGIN_MEDIAN
        result = GOOD if high <= margin else BAD if low > margin else OPEN
        middle = median_gap([tuple(float(row["latency_s"]) if hit else None for hit, row in ((a, o), (b, s)))
                             for a, b, o, s in pairs.values()])
        out.append((label, f"{middle:+.1f} ms ({low:+.1f} to {high:+.1f})", result))
    return out


def milliseconds(seconds):
    return round(seconds * 1000) if math.isfinite(seconds) else seconds


def median_gap(values):
    ours = statistics.median([milliseconds(o) for o, _ in values if o is not None])
    stock = statistics.median([milliseconds(s) for _, s in values if s is not None])
    return ours - stock


def pair_limits(values, statistic):
    draw = random.Random(SEED)
    results = sorted(statistic(draw.choices(values, k=len(values))) for _ in range(RESAMPLES))
    return results[int(0.05 * RESAMPLES)], results[int(0.95 * RESAMPLES) - 1]


def comparable(levels, sound):
    try:
        ours = float(levels["opendot"][sound])
        stock = float(levels["stock"][sound])
        word = float(levels["word"])
        if not all(map(math.isfinite, (ours, stock, word))):
            raise ValueError
    except (KeyError, TypeError, ValueError, OverflowError):
        return f"not comparable: no measured level of the word and of the {sound} on both devices"
    if abs(ours - stock) > LEVEL_TOLERANCE_DB:
        return f"not comparable: the {sound} is at {ours:g} dB on OpenDot and {stock:g} dB on stock"
    return ""


def whole_rows(path, reader):
    for row in reader:
        if None in row or None in row.values():
            fail(f"{path} line {reader.line_num}: more or fewer fields than columns")
        yield row


def false_stop_lines(path):
    totals = {}
    if path:
        with open(path, newline="", encoding="utf-8-sig") as stream:
            reader = csv.DictReader(stream)
            names = reader.fieldnames or []
            if not {"device", "kind", "hours", "stops"} <= set(names) or len(set(names)) != len(names):
                fail(f"{path}: need the columns device, kind, hours, stops, each once")
            for row in whole_rows(path, reader):
                if row["device"] not in ("opendot", "stock") or row["kind"] not in FALSE_STOPS:
                    fail(f"{path}: unknown device or kind {row['device']!r} {row['kind']!r}")
                try:
                    hours, stops = float(row["hours"]), int(row["stops"])
                except (TypeError, ValueError):
                    fail(f"{path}: hours and stops must be numbers")
                if not hours > 0 or stops < 0 or not math.isfinite(hours):
                    fail(f"{path}: hours must be above zero and stops not below zero")
                total = totals.setdefault((row["device"], row["kind"]), [0.0, 0])
                total[0] += hours
                total[1] += stops
    lines = ["| false stops | OpenDot per hour | stock per hour | limit | result |", "|---|---|---|---|---|"]
    for kind, (label, margin, relative, fewest, none_allowed) in FALSE_STOPS.items():
        cells = []
        for device in ("opendot", "stock"):
            total = totals.get((device, kind))
            cells.append(f"{total[1] / total[0]:.2f} ({total[1]} in {total[0]:g} h)" if total else "-")
        ours, stock = totals.get(("opendot", kind)), totals.get(("stock", kind))
        if none_allowed and ours and ours[1]:
            result = f"{MISSED}: {ours[1]} on OpenDot, none is allowed"
        elif not ours or relative and not stock:
            result = f"{OPEN}: no hours logged"
        else:
            low, high = (limit / ours[0] for limit in poisson_limits(ours[1]))
            if relative:
                stock_low, stock_high = (limit / stock[0] for limit in poisson_limits(stock[1]))
                low, high = low - stock_high, high - stock_low
            logged = min(ours[0], stock[0]) if relative else ours[0]
            enough = logged >= fewest or math.isclose(logged, fewest)
            result = BAD if low > margin else GOOD if enough and high <= margin else OPEN
            if result == OPEN and not enough:
                result = f"{OPEN}: {logged:g} h logged, need {fewest}"
        cells.append(f"no event, {margin:g}" if none_allowed else f"{'difference ' if relative else ''}{margin:g}")
        lines.append(f"| {label} | {cells[0]} | {cells[1]} | {cells[2]} | {result} |")
    return lines


def report(plan, identity, rows, levels, false_stops):
    check_rows(plan, identity, rows)
    lines = [f"Plan {identity}, seed {plan['seed']}, {plan['pairs_per_sound']} pairs per sound.", "",
             "| sound | measure | OpenDot | stock | difference in points (90 % interval) | result |",
             "|---|---|---|---|---|---|"]
    latency = ["", "| sound | latency from the end of the word to silence | value | result |", "|---|---|---|---|"]
    checks = []
    for sound in plan["sounds"]:
        planned = planned_pairs(plan, sound)
        unequal = comparable(levels, sound)
        controls = [row for row in rows if row["sound"] == sound and row["control"] == "1"]
        alone = sum(row["status"] == "stopped" for row in controls)
        wanted = sum(trial["control"] and trial["sound"] == sound
                     for block in plan["blocks"] for trial in block["trials"])
        absent = wanted - sum(row["status"] in VALID for row in controls)
        invalid = unequal or (f"{OPEN}: the {sound} ended on its own in {alone} trials without a word"
                              if alone else "") or \
            (f"{OPEN}: {absent} of {wanted} trials without a word are missing or invalid" if absent else "")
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
                      + f"; {alone} of {wanted} trials without a word ended on their own.")
    return "\n".join(lines + latency + [""] + false_stop_lines(false_stops) + [""] + checks)


def compare(args):
    plan, identity = load_plan(args.plan)
    rows = []
    for path in args.results:
        with open(path, newline="", encoding="utf-8-sig") as stream:
            reader = csv.DictReader(stream)
            if reader.fieldnames != COLUMNS:
                fail(f"{path}: not a CSV written by read")
            rows.extend(whole_rows(path, reader))
    try:
        levels = parse(Path(args.levels).read_bytes()) if args.levels else {}
    except (OSError, ValueError) as error:
        fail(f"cannot use the levels {args.levels}: {error}")
    print(report(plan, identity, rows, levels, args.false_stops))


class Once(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        if getattr(namespace, self.dest) is not self.default:
            fail(f"{option_string} is given twice")
        setattr(namespace, self.dest, values)


def main(argv=None):
    parser = argparse.ArgumentParser(description="Compare how two devices obey \"stop\" (docs/stop-comparison.md)")
    commands = parser.add_subparsers(required=True)
    sub = commands.add_parser("make")
    sub.add_argument("--words", required=True)
    sub.add_argument("--out", required=True)
    sub.add_argument("--seed", type=int, default=1)
    sub.add_argument("--pairs", type=int, default=200)
    sub.add_argument("--sounds", nargs="+", choices=SOUNDS, default=list(SOUNDS), action=Once)
    sub.add_argument("--prepare", type=float, default=30.0)
    sub.set_defaults(run=make)
    sub = commands.add_parser("read")
    sub.add_argument("--plan", required=True)
    sub.add_argument("--recordings", required=True)
    sub.add_argument("--out", required=True)
    sub.set_defaults(run=read)
    sub = commands.add_parser("compare")
    sub.add_argument("--plan", required=True)
    sub.add_argument("--results", nargs="+", required=True, action=Once)
    sub.add_argument("--levels", action=Once)
    sub.add_argument("--false-stops", action=Once)
    sub.set_defaults(run=compare)
    args = parser.parse_args(argv)
    args.run(args)


if __name__ == "__main__":
    sys.exit(main())

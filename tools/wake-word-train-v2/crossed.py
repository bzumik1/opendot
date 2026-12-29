# SPDX-License-Identifier: MIT OR Apache-2.0
import argparse
from concurrent.futures import ThreadPoolExecutor
from functools import partial
import hashlib
from itertools import batched
import json
from pathlib import Path
import struct
import subprocess

from freeze import sha
import numpy as np
from scenes import Bank

ROOT = Path("/workspace/od-wakeword3")
PREP = Path("/workspace/od-wakeword2/run/prepared")
HARNESS = ROOT / "run/target-s5/release/opendot-wake-harness"
EXPORTS = ROOT / "run/round4/astra/full/exports"
MODELS = {
    "T-30000": (EXPORTS / "T-30000/model.tflite", 254),
    "T-60000": (EXPORTS / "T-60000/model.tflite", 254),
    "T-L-30000": (EXPORTS / "T-L-30000/model.tflite", 254),
    "T-L-60000": (EXPORTS / "T-L-60000/model.tflite", 254),
    "stock": (Path("/workspace/od-wakeword/try-stock/okay_nabu.tflite"), 247),
    "round2": (Path("/workspace/od-wakeword2/run/model/model.tflite"), 179),
}
PINS = {
    "T-30000": "12bcd14ed90a042da3d2ecce797423d1edd00f96af1ff8eee579b3e5a90c6d87",
    "T-60000": "519781dbe01793770132bc745f9df76fed0410f387a70fc533b933982339f25c",
    "T-L-30000": "e9196a2436ff7249a48159639888a1020fd50f3184866a536b5da63a16707e30",
    "T-L-60000": "c7bb0531a46968e678c3be7d57cde610fe1877b3540cbf8cb31725e5deba457c",
    "stock": "0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891",
    "round2": "d33fae9b25489fa501fae9f3855934cc4090be8162f250fd12bad648c2706798",
}
ROOMS = "dbbf48213a7a0b0c0efbbce79b42aeea89e7e805fe36935e7680fc164306cd8a"
CELLS = ((0, 0), (1, 0), (0, 1), (1, 1))
RATE = 16000
LEAD, TAIL = 43200, 24000
DRAWS = 10000


class Rooms:
    def __init__(self):
        index = json.loads((PREP / "rir-validate.json").read_bytes())
        data = (PREP / "rir-validate.bin").read_bytes()
        if index["sha256"] != ROOMS or sha(data) != ROOMS:
            raise ValueError("rooms changed")
        ends = np.cumsum([r["length"] for r in index["items"]])
        self.taps = np.split(np.frombuffer(data, "<i2").astype(float), ends[:-1])


def rms(x):
    return float(np.sqrt(np.mean(np.square(x))))


def decibel(x):
    return 10 ** (x / 20)


def segment(rng, bank, n, floor=30.0):
    for _ in range(100):
        x = np.asarray(bank[int(rng.integers(len(bank.items)))], float)
        x = np.tile(x, -(-n // len(x)))
        i = int(rng.integers(len(x) - n + 1))
        if rms(x[i : i + n]) >= floor:
            return x[i : i + n].copy()
    raise RuntimeError("no usable background")


def through(x, taps):
    peak = int(np.argmax(np.abs(taps)))
    size = 1 << (len(x) + len(taps)).bit_length()
    return np.fft.irfft(np.fft.rfft(x, size) * np.fft.rfft(taps, size), size)[peak : peak + len(x)]


def tilted(x, amount):
    octaves = np.log2(np.maximum(np.fft.rfftfreq(len(x), 1 / RATE), 60) / 1000)
    return np.fft.irfft(np.fft.rfft(x) * decibel(octaves * amount), len(x))


def scenes(rng, dry, speech, noise, rooms):
    start, end = LEAD, LEAD + len(dry)
    n = end + TAIL
    word, before = np.zeros(n), np.zeros(n)
    word[start:end] = dry
    length = start - int(rng.integers(RATE // 20, RATE // 2))
    earlier = segment(rng, speech, length)
    earlier[-RATE // 100 :] *= np.linspace(1, 0, RATE // 100)
    before[:length] = earlier * rms(dry) / rms(earlier) * decibel(rng.uniform(-6, 3))
    if rng.random() < 0.5:
        amount = rng.uniform(-3, 3)
        word, before = tilted(word, amount), tilted(before, amount)
    if rng.random() < 0.6:
        taps = rooms[int(rng.integers(len(rooms)))]
        word, before = through(word, taps), through(before, taps)
    level = rms(word[start:end])
    sound = segment(rng, noise, n)
    snr = rng.uniform(-3, 20)
    sound *= level / rms(sound) / decibel(snr)
    gain = 32768 * decibel(rng.uniform(-45, -15)) / level
    floor = rng.standard_normal(n) * 32768 * decibel(rng.uniform(-80, -55))
    cells = [(word + s * before + b * sound) * gain + floor for s, b in CELLS]
    gain = min(1, 32440 / max(np.abs(x).max() for x in cells))
    return [np.rint(x * gain).astype("<i2") for x in cells], start, end, snr


def outcome(events, start, end):
    left, right = (start + end) // 2, end + RATE
    timed = any(left < t <= right for t in events)
    return [not timed, bool(events), any(t <= left for t in events)]


def detect(name, clips):
    model, cutoff = MODELS[name]
    if sha(model.read_bytes()) != PINS[name]:
        raise ValueError("model changed")
    args = [HARNESS, "detect", model, PINS[name], str(cutoff)]
    data = b"".join(struct.pack("<I", len(x)) + x.tobytes() for x in clips)
    done = subprocess.run(args, input=data, stdout=subprocess.PIPE, check=True)
    rows = [json.loads(line) for line in done.stdout.splitlines()][:-1]
    if [r["samples"] for r in rows] != [len(x) for x in clips]:
        raise ValueError("clips lost")
    return [[t for t, _ in r["detections"]] for r in rows]


def panel(kind, limit=None):
    bank = Bank(PREP, "voice-validate-" + kind)
    speech, noise = Bank(PREP, "speech-validate"), Bank(PREP, "noise-validate")
    rooms = Rooms().taps
    for i, item in enumerate(bank.items[:limit]):
        seed = int(sha(f"26001228/{kind}/{i}".encode())[:32], 16)
        clips, start, end, snr = scenes(
            np.random.default_rng(seed), np.asarray(bank[i], float), speech, noise, rooms
        )
        yield f"{item['voice']}/{item['speaker']}", clips, start, end, snr


def score(kind, limit=None):
    result = {"groups": [], "snr": [], "flags": {name: [] for name in MODELS}}
    pin = hashlib.sha256()
    with ThreadPoolExecutor(len(MODELS)) as pool:
        for rows in batched(panel(kind, limit), 100):
            clips = [x for row in rows for x in row[1]]
            spans = [(row[2], row[3]) for row in rows for _ in CELLS]
            for x in clips:
                pin.update(x.tobytes())
            for name, found in zip(
                MODELS, pool.map(partial(detect, clips=clips), MODELS), strict=True
            ):
                flags = [outcome(e, *span) for e, span in zip(found, spans, strict=True)]
                shape = (len(rows), len(CELLS), 3)
                result["flags"][name] += np.array(flags).reshape(shape).tolist()
            result["groups"] += [row[0] for row in rows]
            result["snr"] += [row[4] for row in rows]
    return result | {"pcm": pin.hexdigest()}


def contrasts(m):
    clear, speech, noise, both = m
    return {
        "clear": clear,
        "speech": speech,
        "noise": noise,
        "both": both,
        "speech_alone": speech - clear,
        "speech_in_noise": both - noise,
        "noise_alone": noise - clear,
        "noise_after_speech": both - speech,
        "speech_effect": (speech - clear + both - noise) / 2,
        "noise_effect": (noise - clear + both - speech) / 2,
        "interaction": both - speech - noise + clear,
        "speech_minus_noise": speech - noise,
        "mixed": (clear + speech + 4 * noise + 4 * both) / 10,
    }


def intervals(groups, values):
    names, index = np.unique(groups, return_inverse=True)
    sums = np.zeros((len(names), len(CELLS)))
    np.add.at(sums, index, values)
    sizes = np.bincount(index)
    rng = np.random.default_rng(26001228)
    picks = rng.integers(len(names), size=(DRAWS, len(names)))
    drawn = contrasts((sums[picks].sum(1) / sizes[picks].sum(1)[:, None]).T)
    point = contrasts(sums.sum(0) / sizes.sum())
    return {
        k: [100 * float(point[k]), *(100 * np.percentile(drawn[k], [2.5, 97.5])).tolist()]
        for k in point
    }


def side(effect, limit):
    low, high = effect[1] - limit, effect[2] - limit
    return "above" if low > 1e-9 else "below" if high < -1e-9 else "unclear"


def report(data):
    for kind, label in (
        ("positive", "missed"),
        ("near_miss", "any hit on a similar phrase"),
        ("positive", "hit by the midpoint"),
        ("positive", "hit by the midpoint and missed"),
    ):
        for name, flags in data[kind]["flags"].items():
            missed, some, early = np.moveaxis(np.array(flags), 2, 0)
            values = {
                "missed": missed,
                "any hit on a similar phrase": some,
                "hit by the midpoint": early,
                "hit by the midpoint and missed": early & missed,
            }[label]
            table = intervals(data[kind]["groups"], values.astype(float))
            print(f"{label}, {name}")
            for key, (point, low, high) in table.items():
                print(f"  {key} {point:.2f} ({low:.2f} to {high:.2f})")
            if label == "missed":
                for key in ("speech_effect", "noise_effect", "interaction"):
                    print(f"  {key} against 5: {side(table[key], 5)}")
                print(f"  clear against 15: {side(table['clear'], 15)}")
                print(f"  speech_minus_noise against 0: {side(table['speech_minus_noise'], 0)}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--limit", type=int)
    args = parser.parse_args()
    if args.output.exists():
        raise SystemExit("this result exists already")
    data = {kind: score(kind, args.limit) for kind in ("positive", "near_miss")}
    args.output.write_text(json.dumps(data) + "\n")
    if args.limit is None:
        report(data)


if __name__ == "__main__":
    main()

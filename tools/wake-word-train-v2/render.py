# SPDX-License-Identifier: MIT OR Apache-2.0
from collections import defaultdict
from concurrent.futures import ProcessPoolExecutor
from functools import lru_cache
import json
import multiprocessing as mp
import subprocess
import time

from freeze import sha
from inputs import (
    BASE,
    BIN,
    HERE,
    OUT,
    ROOT,
    PILOT,
    SEED,
    Source,
    digest,
    open_banks,
    training_rows,
    recording,
    write,
)
import numpy as np
from playback import residue
from runtime import Process
from scenes import convolve, draw, level

ROWS = 213
CHUNK = 256
SIZES = {"positive": 49152, "near": 49152, "speech": 172032, "noise": 40960}
if PILOT:
    SIZES = {"positive": 6144, "near": 6144, "speech": 16384, "noise": 4096}
VARIANTS = 2 if PILOT else 4
DIMS = (ROWS, 40)
COMMANDS = {"turn on the light", "set a timer", "stop", "play some music", "what time is it"}


def gap(rng):
    if rng.random() >= 0.35:
        return None
    return 0 if rng.random() < 0.25 else int(rng.integers(1, 4801))


def pick(rng, seq):
    return seq[int(rng.integers(len(seq)))]


def trim(x):
    rms = np.mean(np.square(x[: len(x) // 160 * 160].reshape(-1, 160)), axis=1)
    ids = np.flatnonzero(rms >= rms.max() * 10**-3.5)
    return x[ids[0] * 160 : (ids[-1] + 1) * 160]


def active(x):
    rms = np.mean(np.square(x[: len(x) // 160 * 160].reshape(-1, 160)), axis=1)
    return max(1.0, np.sqrt(np.mean(rms[rms >= rms.max() * 0.001])))


def transform(x, rng, original, human=False):
    speed = 1 if original else rng.uniform(0.9, 1.1)
    if not human:
        speed = max(len(x) / 27840, speed)
    if speed != 1:
        x = np.interp(np.arange(0, len(x), speed), np.arange(len(x)), x)
    if not original:
        freq = np.maximum(125, np.fft.rfftfreq(len(x), 1 / 16000))
        x = np.fft.irfft(np.fft.rfft(x) * (freq / 1000) ** (rng.uniform(-3, 3) / 6.0206), len(x))
    return x


def reverberate(x, rng):
    n = round(rng.uniform(0.15, 0.75) * 16000)
    taps = rng.normal(size=n) * np.exp(-np.log(1000) * np.arange(n) / n)
    taps[:48] = 0
    taps /= np.linalg.norm(taps)
    taps[0] = 10 ** (rng.uniform(-3, 9) / 20)
    delay = int(rng.integers(24, 189))
    return convolve(x, np.pad(taps, (delay, 0))), delay


def window(features, last):
    if last > len(features) or last < 104 or last % 4:
        raise ValueError("invalid score edge")
    x = features[max(0, last - ROWS) : last]
    return np.pad(x, ((ROWS - len(x), 0), (0, 0)), constant_values=-128)


def crop(pcm, end, onset, rng, frontend):
    last = round((end / 160 + 14) / 4) * 4
    warm = window(frontend.features(pcm), last) if PILOT else None
    if rng.random() < 1 / 3:
        target = 116 if rng.random() < 0.5 else 116 + 4 * int(rng.integers(1, 20))
        skip = min(last - target, onset // 640 * 4)
        mixed = window(frontend.features(pcm[skip * 160 :]), last - skip)
    else:
        mixed = warm if PILOT else window(frontend.features(pcm), last)
    return np.stack([warm, mixed]) if PILOT else mixed


def init():
    global data, metadata, banks, commands, front, playback, languages
    banks = open_banks()
    data, metadata = training_rows(banks)
    grouped = defaultdict(list)
    if "multi-speech-train" in banks:
        src = banks["multi-speech-train"]
        for i in src.ids:
            grouped[src.items[i]["lang"]].append(i)
    languages = list(grouped.values())
    near = banks["voice-train-near_miss"]
    commands = [i for i in near.ids if near.items[i]["text"] in COMMANDS]
    front = Process([BIN, "features"])
    playback = np.load(OUT / "playback.npy", mmap_mode="r")


@lru_cache(maxsize=8)
def human(key):
    return recording(data, metadata, banks, key)


FLOOR = 32768 * 10 ** (-70 / 20)


def gain(x, db):
    return 32768 * 10 ** (db / 20) / active(x)


def quantize(x):
    return np.rint(x * min(1, 32767 / max(1, np.max(np.abs(x))))).astype("<i2")


def segment(src, n, rng):
    ids = src.ids
    if src.path_name == "speech-train" and languages and rng.random() < 0.5:
        src = banks["multi-speech-train"]
        ids = pick(rng, languages)
    for _ in range(100):
        x = src[pick(rng, ids)]
        if len(x) < min(n, 16000):
            continue
        i = int(rng.integers(max(1, len(x) - n + 1)))
        y = x[i : i + n].astype(float)
        if level(y) >= (1 if src.path_name == "noise-train" else FLOOR):
            return y if len(y) == n else np.resize(y, n)
    raise RuntimeError("no usable background")


def example(job):
    kind, key, start, stop, variant = job
    legacy = kind == "legacy"
    if legacy:
        kind = "human"
    rng = draw("train", f"{SEED}/{key}", kind, start, variant)
    speech, noise = banks["speech-train"], banks["noise-train"]
    n = int(rng.integers(35200, 48001))
    if kind in ("noise", "speech"):
        x = segment(speech if kind == "speech" else noise, n + 19200, rng)
        if kind == "speech" and rng.random() >= 0.25:
            x *= gain(x, rng.uniform(-42, -15))
        if kind == "speech" and rng.random() < 0.45:
            bg = segment(noise, len(x), rng)
            x += bg * (active(x) / level(bg) * 10 ** (-rng.uniform(3, 25) / 20))
        end = n
    else:
        original = kind == "human" and rng.random() < 0.25
        if kind == "human":
            word = human(key)[start:stop].astype(float)
        else:
            word = banks["voice-train-" + ("positive" if kind == "positive" else "near_miss")][
                start
            ].astype(float)
        word = transform(word, rng, original, kind == "human" and not legacy)
        end = n + len(word)
        x = np.pad(word, (n, 19200))
        pause = gap(rng)
        strength = active(word)
        if pause is not None:
            cmd = trim(banks["voice-train-near_miss"][pick(rng, commands)].astype(float))
            take = min(len(cmd), 19200 - pause)
            x[end + pause : end + pause + take] = cmd[:take] * (strength / active(cmd))
        if not original:
            if kind != "human" and rng.random() < 0.5:
                x, delay = reverberate(x, rng)
                end += delay
            x *= gain(x, rng.uniform(-42, -15))
            mode = rng.random()
            snr = (
                rng.uniform(5, 25)
                if mode < 0.7
                else rng.uniform(3, 20)
                if mode < 0.9
                else rng.uniform(-3, 5)
            )
            if rng.random() < 0.1:
                bg = np.resize(playback[int(rng.integers(len(playback)))], len(x)).astype(float)
            else:
                bg = segment(speech if 0.7 <= mode < 0.9 else noise, len(x), rng)
            x += bg * (active(x) / max(level(bg), 1e-10) * 10 ** (-snr / 20))
        else:
            bg = segment(noise, len(x), rng)
            x[:n] = bg[:n] * min(1, strength / level(bg) * 0.03)
    pcm = quantize(x)
    return crop(pcm, end, n, rng, front)


def schedule():
    _, metadata = training_rows(open_banks())
    labels = json.loads((OUT / "labels.json").read_bytes())
    jobs, bounds, groups = [], {}, {}
    sources = {"human": labels}
    if PILOT:
        sources["legacy"] = {
            k: v["spans"]
            for k, v in json.loads((OUT / "evidence.json").read_bytes())["files"].items()
        }
    for kind, regions in sources.items():
        pools = defaultdict(lambda: defaultdict(list))
        begin = len(jobs)
        for key, spans in regions.items():
            lang = metadata[key]["lang"]
            bucket = lang if lang in ("cs", "en") else "other"
            for a, b in spans:
                pools[bucket][metadata[key]["group"]].append(len(jobs))
                jobs.extend((kind, key, a, b, v) for v in range(VARIANTS))
        bounds[kind] = [begin, len(jobs)]
        groups[kind] = {k: list(v.values()) for k, v in pools.items()}
    for kind, count in SIZES.items():
        begin = len(jobs)
        if kind in ("positive", "near"):
            bank = Source("voice-train-" + ("positive" if kind == "positive" else "near_miss"))
            families = defaultdict(lambda: defaultdict(list))
            for i, row in enumerate(bank.items):
                families[row["voice"]][row["speaker"]].append(i)
            pool = [list(family.values()) for family in families.values()]
            for v in range(count):
                rng = draw("train", f"{SEED}/{bank.pin}", kind, v)
                i = pick(rng, pick(rng, pick(rng, pool)))
                jobs.append((kind, bank.pin, i, 0, v))
        else:
            digest_key = json.loads((OUT / "banks.json").read_bytes())[kind + "-train"][0]
            jobs.extend((kind, digest_key, 0, 0, v) for v in range(count))
        bounds[kind] = [begin, len(jobs)]
    return jobs, {"bounds": bounds, "groups": groups}


def render(chunk):
    i, jobs = chunk
    path = OUT / f"features/{i:05}.i8"
    x = np.stack([example(job) for job in jobs])
    tmp = path.with_suffix(".tmp")
    x.tofile(tmp)
    tmp.replace(path)
    return path.name, digest(path)


def make_playback():
    path = OUT / "playback.npy"
    if path.exists():
        return
    local = OUT / "sim"
    (local / "run/bench").mkdir(parents=True, exist_ok=True)
    (local / "bin").mkdir(exist_ok=True)
    guard = local / "bin/guard.sh"
    if not guard.exists():
        guard.symlink_to(ROOT / "bin/guard.sh")
    near = Source("voice-train-near_miss")
    pin = "840d4d61d09b177b62e4ccc3237c96d3eef9342f13dcd62d1b5fb8dd23b8b9b6"
    clips = [residue(local, near, BASE / "astra-aec", pin, str(i), 96000)[0] for i in range(32)]
    np.save(OUT / "pending.npy", np.array(clips, dtype="<f4"))
    (OUT / "pending.npy").replace(path)


def main(start=None):
    start = start or time.monotonic()
    make_playback()
    jobs, plan = schedule()
    print(plan["bounds"], len(jobs), len(jobs) * ROWS * 40 * (2 if PILOT else 1))
    path = OUT / "render.json"
    ident = (
        [digest(HERE / name) for name in ("render.py", "inputs.py", "evidence.py")]
        + [
            digest(OUT / name)
            for name in (
                "banks.json",
                "labels.json",
                "playback.npy",
                "quarantine.json",
                "readers.json",
            )
        ]
        + [digest(BIN), sha(json.dumps(jobs).encode())]
    )
    state = json.loads(path.read_bytes()) if path.exists() else {"identity": ident, "chunks": {}}
    if state["identity"] != ident:
        raise ValueError("render drift")
    (OUT / "features").mkdir(exist_ok=True)
    todo = [
        (i, jobs[i : i + CHUNK])
        for i in range(0, len(jobs), CHUNK)
        if f"{i:05}.i8" not in state["chunks"]
    ]
    with ProcessPoolExecutor(
        max_workers=4, initializer=init, mp_context=mp.get_context("fork")
    ) as pool:
        for i in range(0, len(todo), 12):
            subprocess.run([ROOT / "bin/guard.sh", "64"], check=True, stdout=subprocess.DEVNULL)
            state["chunks"].update(pool.map(render, todo[i : i + 12]))
            write(path, state)
            print(len(state["chunks"]), round(time.monotonic() - start, 1))
            if time.monotonic() - start > 1020:
                return
    write(OUT / "plan.json", plan)
    print("complete", digest(path))


if __name__ == "__main__":
    main()

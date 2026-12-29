# SPDX-License-Identifier: MIT OR Apache-2.0
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
import copy
import inspect
import json
import multiprocessing as mp
import subprocess
import sys
import time

import crossed
from inputs import OUT, ROOT, SEED, digest, write
import numpy as np
import render
from render import CHUNK, DIMS, active, crop, gain, gap, pick, quantize, reverberate, segment, trim
from scenes import draw, level

HOME = ROOT / "run/contrast"
SWEEP = OUT / "locked/sweep"
ARMS = ("old", "new")
STEPS = 15000
LEVELS = (3, 5, 14, 27, 55)
SPEECH = ("speech", "speech-test", "speech-train", "vox-dev")
NOISE = ("noise", "noise-test")
CHECKED = (10, 60, 150, 200, 300, 400, 500, 568)


def earlier(rng, bank, n, strength, chance):
    if rng.random() >= chance:
        return None
    length = n - int(rng.integers(800, 8001))
    x = segment(bank, length, rng)
    x[-160:] *= np.linspace(1, 0, 160)
    return np.pad(x * strength / level(x) * 10 ** (rng.uniform(-6, 3) / 20), (0, n - length))


def example(job, changed=True):
    kind, key, start, stop, variant = job
    if kind in ("speech", "noise"):
        return render.example(job)
    banks, commands = render.banks, render.commands
    rng = draw("train", f"{SEED}/{key}", kind, start, variant)
    extra = draw("train", f"{SEED}/{key}", kind + "-earlier", start, variant)
    speech, noise = banks["speech-train"], banks["noise-train"]
    n = int(rng.integers(35200, 48001))
    human = kind == "human"
    original = human and rng.random() < 0.25
    if human:
        word = render.human(key)[start:stop].astype(float)
    else:
        word = banks["voice-train-" + ("positive" if kind == "positive" else "near_miss")][start]
        word = word.astype(float)
    word = render.transform(word, rng, original, human)
    end = n + len(word)
    x = np.pad(word, (n, 19200))
    pause = gap(rng)
    strength = active(word)
    if pause is not None:
        cmd = trim(banks["voice-train-near_miss"][pick(rng, commands)].astype(float))
        take = min(len(cmd), 19200 - pause)
        x[end + pause : end + pause + take] = cmd[:take] * (strength / active(cmd))
    if original:
        bg = segment(noise, len(x), rng)
        x[:n] = bg[:n] * min(1, strength / level(bg) * 0.03)
        return crop(quantize(x), end, n, rng, render.front)
    before = earlier(extra, speech, n, strength, 2 / 3 if human else 1 / 2) if changed else None
    before = np.zeros(len(x)) if before is None else np.pad(before, (0, len(x) - n))
    if not human and rng.random() < 0.5:
        before = reverberate(before, copy.deepcopy(rng))[0]
        x, delay = reverberate(x, rng)
        end += delay
    factor = gain(x, rng.uniform(-42, -15))
    x *= factor
    mode = rng.random()
    if mode < 0.7:
        snr = rng.uniform(5, 25)
        if changed:
            snr = -3 + (snr - 5) * 23 / 20
    else:
        snr = rng.uniform(3, 20) if mode < 0.9 else rng.uniform(-3, 5)
    if rng.random() < 0.1:
        clips = render.playback
        bg = np.resize(clips[int(rng.integers(len(clips)))], len(x)).astype(float)
    else:
        bg = segment(speech if 0.7 <= mode < 0.9 else noise, len(x), rng)
    x += bg * (active(x) / max(level(bg), 1e-10) * 10 ** (-snr / 20))
    return crop(quantize(x + before * factor), end, n, rng, render.front)


def frozen():
    jobs, plan = render.schedule()
    manifest = json.loads((OUT / "render.json").read_bytes())
    if manifest["identity"][-1] != render.sha(json.dumps(jobs).encode()):
        raise ValueError("schedule changed")
    return jobs, plan["bounds"], manifest["chunks"]


def same(chunk):
    i, jobs, expected = chunk
    x = np.stack([example(job, False) for job in jobs])
    return i, render.sha(x.tobytes()) == expected


def store(chunk):
    i, jobs = chunk
    path = HOME / f"features/{i:05}.i8"
    np.stack([example(job) for job in jobs]).tofile(path)
    return path.name, digest(path)


def redo(chunk):
    i, jobs = chunk
    return i, render.sha(np.stack([example(job) for job in jobs]).tobytes())


def workers(count=4, initializer=None):
    return ProcessPoolExecutor(count, initializer=initializer, mp_context=mp.get_context("fork"))


def check():
    jobs, _, chunks = frozen()
    todo = [(i, jobs[i * CHUNK :][:CHUNK], chunks[f"{i * CHUNK:05}.i8"]) for i in CHECKED]
    with workers(initializer=render.init) as pool:
        results = list(pool.map(same, todo))
    print("unchanged draws give the old bank", results)
    if not all(ok for _, ok in results):
        raise ValueError("renderer differs")


def again():
    jobs, _, _ = frozen()
    chunks = json.loads((HOME / "render.json").read_bytes())["chunks"]
    todo = [(i, jobs[i * CHUNK :][:CHUNK]) for i in CHECKED[:4]]
    with workers(initializer=render.init) as pool:
        for i, x in pool.map(redo, todo):
            if x != chunks[f"{i * CHUNK:05}.i8"]:
                raise ValueError("not reproducible")
    print("chunks come out the same again", CHECKED[:4])


def bank(seconds):
    start = time.monotonic()
    subprocess.run([ROOT / "bin/guard.sh", "1500"], check=True)
    jobs, bounds, _ = frozen()
    (HOME / "features").mkdir(parents=True, exist_ok=True)
    path = HOME / "render.json"
    code = inspect.getsource(earlier) + inspect.getsource(example)
    ident = [render.sha(code.encode()), digest(OUT / "render.json")]
    state = json.loads(path.read_bytes()) if path.exists() else {"identity": ident, "chunks": {}}
    if state["identity"] != ident:
        raise ValueError("render drift")
    todo = [
        (i, jobs[i : i + CHUNK])
        for i in range(0, bounds["near"][1], CHUNK)
        if f"{i:05}.i8" not in state["chunks"]
    ]
    with workers(initializer=render.init) as pool:
        for i in range(0, len(todo), 12):
            state["chunks"].update(pool.map(store, todo[i : i + 12]))
            write(path, state)
            elapsed = time.monotonic() - start
            print(len(state["chunks"]), "left", len(todo) - i - 12, round(elapsed, 1))
            if elapsed > seconds:
                return


def sampler(arm):
    from fit import Sampler

    result = Sampler()
    if arm == "new":
        chunks = json.loads((HOME / "render.json").read_bytes())["chunks"]
        if len(chunks) != -(-result.bounds["near"][1] // CHUNK):
            raise ValueError("incomplete features")
        for name, pin in chunks.items():
            path = HOME / "features" / name
            if digest(path) != pin:
                raise ValueError("features changed")
            i = int(path.stem) // CHUNK
            result.parts[i] = np.memmap(path, "i1", "r").reshape(-1, *DIMS)
    return result


def fit(arm, target=STEPS, total=STEPS):
    from fit import export
    from network import Network, rate
    import tensorflow as tf

    tf.config.experimental.enable_op_determinism()
    tf.random.set_seed(SEED)
    directory = HOME / f"{arm}-{target}"
    if (directory / "model.tflite").exists():
        raise SystemExit("this fit exists already")
    source, network = sampler(arm), Network("T")
    log, start = [], None
    for step in range(1, target + 1):
        inputs, edges = source.get(step)
        loss = network.step(inputs, edges, np.float32(rate(step, total)), np.float32(0))
        start = start or time.monotonic()
        if step % 500 == 0:
            value, speed = float(loss.numpy()), (step - 1) / (time.monotonic() - start)
            if not np.isfinite(value):
                raise ValueError("unstable")
            log.append([step, value, speed])
            print("step", arm, step, round(value, 5), round(speed, 2), "steps/s")
    export(network, source, directory)
    write(directory / "log.json", log)


def smoke():
    fit("old", 500, 60000)
    if digest(HOME / "old-500/model.tflite") != digest(OUT / "straight/T/export/model.tflite"):
        raise ValueError("the loop differs from the recorded one")
    print("the loop gives the recorded model")


def models():
    return {arm: HOME / f"{arm}-{STEPS}/model.tflite" for arm in ARMS}


def listen(job):
    from replay import audio
    from runtime import Process

    arm, panel = job
    path = HOME / f"hits-{arm}-{panel}.npy"
    if not path.exists():
        start = time.monotonic()
        proc = Process([SWEEP, models()[arm], "counts"])
        hits = [[r[1] for r in proc.score(pcm)] for _, pcm in audio(panel)]
        proc.close()
        np.save(path, np.array(hits, dtype=np.int32))
        print(arm, panel, len(hits), round(time.monotonic() - start, 1), "s")


def hear(arm):
    with workers() as pool:
        list(pool.map(listen, [(arm, p) for p in ("vox-dev", *SPEECH[:3], *NOISE)]))


def judge(answers, start, end):
    if len(answers) != 256 or any(len(events) != n for _, n, *events in answers):
        raise ValueError("truncated events")
    return [crossed.outcome([t for t, _ in events], start, end) for _, _, *events in answers]


def replies(proc, clips):
    return [proc.score(x) for x in clips]


def words(kind, names=("T-30000", *ARMS)):
    from runtime import Process

    paths = {"T-30000": crossed.MODELS["T-30000"][0], **models()}
    paths = {name: paths[name] for name in names}
    procs = {name: Process([SWEEP, path, "events"]) for name, path in paths.items()}
    flags = {name: [] for name in paths}
    with ThreadPoolExecutor(len(procs)) as pool:
        for _, clips, start, end, _ in crossed.panel(kind):
            turns = {n: pool.submit(replies, p, clips) for n, p in procs.items()}
            for name, turn in turns.items():
                flags[name].append([judge(a, start, end) for a in turn.result()])
    for proc in procs.values():
        proc.close()
    known = json.loads((ROOT / "run/crossed/result.json").read_bytes())[kind]
    if np.array(flags["T-30000"])[:, :, 254].tolist() != known["flags"]["T-30000"]:
        raise ValueError("scorer differs from the diagnosis")
    print(kind, "T 30k as in the diagnosis")
    if len(names) == 1:
        return
    np.savez_compressed(
        HOME / f"words-{kind}.npz",
        groups=known["groups"],
        **{k: np.array(v) for k, v in flags.items()},
    )


def score(*names):
    with workers(2) as pool:
        jobs = [pool.submit(words, kind, *names) for kind in ("positive", "near_miss")]
        for job in jobs:
            job.result()


def lowest(hits, limit):
    over = np.flatnonzero(hits[:255] > limit)
    cutoff = int(over[-1]) + 1 if len(over) else 0
    return cutoff if cutoff < 255 else None


def verdict(table):
    effects = [table[k] for k in ("speech_effect", "noise_effect")]
    falls = [crossed.side(x, 0) == "below" for x in effects]
    if any(falls):
        if crossed.side(table["mixed"], 0) != "below":
            return "C"
        return "A" if all(falls) else "B, speech" if falls[0] else "B, noise"
    return "D" if all(crossed.side(x, -5) == "above" for x in effects) else "E"


def reverse(missed, hits, share):
    counts = missed.sum(0).astype(int)
    total = counts[0] + counts[1] + 4 * counts[2] + 4 * counts[3]
    cuts = np.flatnonzero(100 * total[:255] <= share * 10 * len(missed))
    if not len(cuts):
        return None
    cut = int(max(cuts, key=lambda c: (-hits[c], c)))
    return cut, 10 * total[cut] / len(missed), int(hits[cut])


def report():
    data = {k: np.load(HOME / f"words-{k}.npz") for k in ("positive", "near_miss")}
    groups = data["positive"]["groups"]
    missed = {arm: data["positive"][arm][..., 0].astype(float) for arm in ARMS}
    some = {arm: data["near_miss"][arm][..., 1].astype(float) for arm in ARMS}
    total = {
        arm: [sum(np.load(HOME / f"hits-{arm}-{p}.npy").sum(0) for p in s) for s in (SPEECH, NOISE)]
        for arm in ARMS
    }
    reading = None
    for limit in LEVELS:
        cuts = {arm: lowest(total[arm][0], limit) for arm in ARMS}
        print(f"\nat most {limit} hits in speech, cutoffs {cuts}")
        tables = {}
        for arm, cut in cuts.items():
            if cut is None:
                print(f"  {arm}: out of reach, {total[arm][0][254]} hits at 254")
                continue
            tables[arm] = crossed.intervals(groups, missed[arm][:, :, cut])
            similar = 100 * some[arm][:, :, cut].mean(0)
            print(
                f"  {arm}: hits {total[arm][0][cut]} speech, {total[arm][1][cut]} noise; "
                f"similar {similar.round(1).tolist()}"
            )
        if len(tables) < 2:
            continue
        gap = crossed.intervals(
            groups, missed["new"][:, :, cuts["new"]] - missed["old"][:, :, cuts["old"]]
        )
        for key in gap:
            cells = [
                f"{a:.1f} ({b:.1f} to {c:.1f})"
                for a, b, c in (tables["old"][key], tables["new"][key], gap[key])
            ]
            print(f"  {key}: old {cells[0]}, new {cells[1]}, change {cells[2]}")
        if reading is None and max(t["clear"][0] for t in tables.values()) <= 30:
            reading = limit
            cost = {"below": "clear words gain", "above": "clear words lose"}
            clear = cost.get(crossed.side(gap["clear"], 0), "a cost in clear words is not excluded")
            print(f"  reading level, outcome {verdict(gap)}; {clear}")
    print("\nreading level", reading)
    for share in (20, 30, 40):
        found = {arm: reverse(missed[arm], total[arm][0], share) for arm in ARMS}
        for arm, point in found.items():
            if point is None:
                print(f"at most {share} % missed, {arm}: out of reach")
            else:
                cut, lost, hits = point
                noise = total[arm][1][cut]
                print(
                    f"{share} %, {arm}: cutoff {cut}, missed {lost:.1f}, hits {hits}, {noise} noise"
                )
        if share == 30:
            points = [found[arm] for arm in ARMS]
            if None in points:
                print("reverse check: inconclusive")
            else:
                print("reverse check:", "passes" if points[1][2] <= points[0][2] else "fails")


if __name__ == "__main__":
    task, *rest = sys.argv[1:]
    tasks = {
        "check": check,
        "bank": lambda: bank(float(rest[0])),
        "again": again,
        "smoke": smoke,
        "fit": lambda: fit(rest[0]),
        "hear": lambda: hear(rest[0]),
        "known": lambda: score(("T-30000",)),
        "score": score,
        "report": report,
    }
    HOME.mkdir(parents=True, exist_ok=True)
    tasks[task]()

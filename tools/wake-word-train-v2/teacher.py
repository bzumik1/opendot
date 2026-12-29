# SPDX-License-Identifier: MIT OR Apache-2.0
from concurrent.futures import ProcessPoolExecutor
import json
import multiprocessing as mp
from pathlib import Path
import sys
import time

import crossed
from inputs import OUT, ROOT, write
import numpy as np
from replay import SPEECH, audio

APP = Path("/workspace/od-ha-streaming/src/app-voice-support-0.4.0/voice_support")
MODEL = Path("/workspace/od-ha-streaming/voice-data/models/parakeet-tdt_ctc-110m-en-int8")
HOME = ROOT / "run/teacher"
SWEEP = OUT / "locked/sweep"
PARTS = [(p, 0, 1) for p in SPEECH if p != "speech-train"] + [
    ("speech-train", k, 3) for k in range(3)
]
SEED = 26001229
SPAN, TIGHT, AFTER = 31200, 22400, 1920
KNOWN = {254: 3, 253: 4, 252: 4}
DRAWS = 2000
MARGIN = 0.3
NAMES = ("clean", "speech", "noise", "both")


class Teacher:
    def __init__(self):
        sys.path.append(str(APP))
        from voice.ctc.model import CtcModel
        from voice.ctc_wake import WAKE_WORDS
        from voice.wake_ratio import WakeRatio

        wake = WAKE_WORDS["okay_nabu"]
        self.model = CtcModel(MODEL, num_threads=1)
        self.ratio = WakeRatio(wake.spellings[0], threshold=wake.threshold, rivals=wake.rivals)
        self.ratio.train(self.model)

    def score(self, pcm):
        logs, _ = self.model.log_probs(np.asarray(pcm, np.float32) / 32768)
        found = self.ratio.judge_log_probs(logs)
        return [np.inf if v is None else v for v in (found.score, found.rival_margin)]


def heard(windows):
    global teacher
    if "teacher" not in globals():
        teacher = Teacher()
    return [teacher.score(x) for x in windows]


def score(windows):
    with ProcessPoolExecutor(4, mp_context=mp.get_context("fork")) as pool:
        parts = [windows[i : i + 40] for i in range(0, len(windows), 40)]
        return np.array([r for part in pool.map(heard, parts) for r in part])


def lead(kind, i):
    seed = int(crossed.sha(f"26001228/{kind}/{i}".encode())[:32], 16)
    return int(np.random.default_rng(seed).integers(crossed.RATE // 20, crossed.RATE // 2))


def clips(kind, width, first, last):
    path = HOME / f"clips-{kind}-{width}-{first}.npy"
    size = {"long": SPAN, "tight": TIGHT}[width]
    start = time.monotonic()
    rows = list(crossed.panel(kind, last))[first:]
    windows = [x[row[3] + AFTER - size : row[3] + AFTER] for row in rows for x in row[1]]
    if any(len(x) != size for x in windows):
        raise ValueError("short window")
    np.save(path, score(windows).reshape(len(rows), len(crossed.CELLS), 2))
    print(path.name, len(rows), round(time.monotonic() - start, 1), "s")


def back(pcm, at, last):
    return pcm[max(0, last, at - SPAN) : at]


def seek(job):
    from runtime import Process

    panel, part, parts = job
    proc = Process([SWEEP, crossed.MODELS["T-30000"][0], "events"])
    found, pieces, spare = [], {}, []
    for i, (_, pcm) in enumerate(audio(panel)):
        if i % parts != part:
            continue
        rows = proc.score(pcm)
        if len(rows) != 256 or any(len(events) != n for _, n, *events in rows):
            raise ValueError("truncated events")
        for cutoff, (_, _, *events) in enumerate(rows[128:], 128):
            last = 0
            for t, _ in events:
                found.append((cutoff, i, last, t))
                pieces[i, last, t] = back(pcm, t, last).copy()
                last = t
        if len(pcm) > SPAN:
            rng = np.random.default_rng([SEED, SPEECH.index(panel), i])
            at = int(rng.integers(SPAN, len(pcm)))
            if crossed.rms(pcm[at - SPAN : at].astype(float)) >= 30:
                spare.append((i, back(pcm, at, 0).copy()))
    proc.close()
    return found, pieces, spare


def wrong():
    parts = {p: ([], {}, []) for p in SPEECH}
    with ProcessPoolExecutor(6, mp_context=mp.get_context("fork")) as pool:
        for (panel, *_), (found, pieces, spare) in zip(PARTS, pool.map(seek, PARTS), strict=True):
            parts[panel][0].extend(found)
            parts[panel][1].update(pieces)
            parts[panel][2].extend(spare)
    hits = np.zeros(256, int)
    for found, *_ in parts.values():
        np.add.at(hits, [c for c, *_ in found], 1)
    if any(hits[c] != n for c, n in KNOWN.items()):
        raise ValueError(f"other events than recorded {hits[250:255]}")
    cutoff = max(c for c in range(128, 255) if hits[c] >= 100)
    result = {"cutoff": cutoff}
    for name, level in (("wrong", cutoff), ("shipped", 254)):
        rows = [
            (panel, i, t, pieces[i, last, t])
            for panel, (found, pieces, _) in parts.items()
            for c, i, last, t in found
            if c == level
        ]
        found = score([x for *_, x in rows]).tolist()
        result[name] = [
            [panel, i, t, len(x), *s] for (panel, i, t, x), s in zip(rows, found, strict=True)
        ]
    spare = [(panel, i, x) for panel, (*_, s) in parts.items() for i, x in s]
    picks = np.random.default_rng(SEED).choice(len(spare), min(2000, len(spare)), replace=False)
    spare = [spare[i] for i in sorted(picks)]
    found = score([x for *_, x in spare]).tolist()
    result["random"] = [[p, i, *s] for (p, i, _), s in zip(spare, found, strict=True)]
    write(HOME / "speech.json", result)
    print("cutoff", cutoff, "light-ups", len(result["wrong"]), "random", len(spare))


def merged(found, rivals=True):
    scores, margin = np.moveaxis(np.asarray(found, float), -1, 0)
    return np.where(margin <= MARGIN, scores, np.inf) if rivals else scores


def passing(scores, weights, limit):
    order = np.argsort(scores, kind="stable")
    ordered, total = scores[order], np.cumsum(weights[order])
    over = np.flatnonzero(total > limit + 1e-9)
    return ordered[over[0]] if len(over) else np.inf


def threshold(screens):
    ceiling = min(passing(*screen) for screen in screens)
    known = np.concatenate([s[0] for s in screens])
    below = known[(known < ceiling) & np.isfinite(known)]
    return float(below.max()) if len(below) else -np.inf


def load(kind, width):
    paths = sorted(
        HOME.glob(f"clips-{kind}-{width}-*.npy"), key=lambda p: int(p.stem.split("-")[-1])
    )
    return np.concatenate([np.load(p) for p in paths])


def report(width="long", rivals=True):
    known = json.loads((ROOT / "run/crossed/result.json").read_bytes())
    speech = json.loads((HOME / "speech.json").read_bytes())
    texts = json.loads((crossed.PREP / "voice-validate-near_miss.json").read_bytes())["items"]
    now = np.array([r["text"] == "okay now" for r in texts])
    words, near = (merged(load(kind, width), rivals) for kind in ("positive", "near_miss"))
    flags = {k: np.array(known[k]["flags"]["T-30000"]) for k in known}
    lost, near_hits = flags["positive"][..., 0], ~flags["near_miss"][..., 0].astype(bool)
    lost = lost.astype(bool)
    groups = [np.array(known[k]["groups"]) for k in ("positive", "near_miss")]
    names = np.unique(np.concatenate(groups))
    who, near_who = (np.searchsorted(names, g) for g in groups)
    wrong = merged([r[-2:] for r in speech["wrong"]], rivals)
    spare = merged([r[-2:] for r in speech["random"]], rivals)
    files = sorted({(r[0], r[1]) for k in ("wrong", "random") for r in speech[k]})
    index = {f: i for i, f in enumerate(files)}
    wrong_file, spare_file = (
        np.array([index[r[0], r[1]] for r in speech[k]]) for k in ("wrong", "random")
    )

    def once(voices, recordings):
        w, n = voices[who], np.repeat(voices[near_who], 4)
        hits, flat = near_hits.ravel(), near.ravel()
        special = np.repeat(now, 4)
        a, b = recordings[wrong_file], recordings[spare_file]
        cut = threshold(
            [
                (flat, n, (n * hits).sum()),
                (flat[special], n[special], (n * hits)[special].sum()),
                (wrong, a, 0.1 * a.sum()),
                (spare, b, 0.01 * b.sum()),
            ]
        )
        gain = 100 * (w[:, None] * (lost * 1.0 - (words > cut))).sum(0) / w.sum()
        return cut, gain

    cut, gain = once(np.ones(len(names)), np.ones(len(files)))
    rng = np.random.default_rng(SEED)
    drawn = [
        once(
            np.bincount(rng.integers(len(names), size=len(names)), minlength=len(names)),
            np.bincount(rng.integers(len(files), size=len(files)), minlength=len(files)),
        )
        for _ in range(DRAWS)
    ]
    low, high = np.percentile([g for _, g in drawn], [2.5, 97.5], axis=0)
    print(
        f"\n{width} window, {'with' if rivals else 'without'} rivals,",
        f"light-ups at {speech['cutoff']}",
    )
    print("threshold", round(cut, 3), np.percentile([c for c, _ in drawn], [2.5, 97.5]).round(3))
    for level, label in ((cut, "matched"), (1.1, "app")):
        missed = words > level
        print(f" {label} {level:.3f}: random {(spare <= level).sum()}/{len(spare)},", end=" ")
        print(f"light-ups {(wrong <= level).sum()}/{len(wrong)}, okay now", end=" ")
        print(f"{(near[now] <= level).sum()} (T {near_hits[now].sum()}) of {near[now].size}")
        for i, name in enumerate(NAMES):
            t, m = lost[:, i], missed[:, i]
            print(
                f"  {name}: missed T {100 * t.mean():.1f} teacher {100 * m.mean():.1f};"
                f" only T misses {(t & ~m).sum()}, only teacher {(m & ~t).sum()};"
                f" similar T {near_hits[:, i].sum()} teacher {(near[:, i] <= level).sum()}"
            )
    for i, name in enumerate(NAMES):
        print(f" gain {name}: {gain[i]:.1f} ({low[i]:.1f} to {high[i]:.1f})")
    print(" any hit of T on similar phrases", flags["near_miss"][..., 1].sum(0).tolist())
    shipped = merged([r[-2:] for r in speech["shipped"]], rivals)
    print(" the three at 254:", shipped.round(2).tolist())
    passed = min(gain[1:]) >= 5 and min(low[1:]) > 0 and gain[0] >= -5
    print(" gate:", "passes" if passed else "fails")
    if width == "long":
        spans = [
            r["length"]
            for r in json.loads((crossed.PREP / "voice-validate-positive.json").read_bytes())[
                "items"
            ]
        ]
        heard = np.array([SPAN - AFTER - n - lead("positive", i) for i, n in enumerate(spans)])
        some = heard >= 1600
        print(f" earlier speech of 100 ms or more in {some.sum()} of {len(some)} windows,", end=" ")
        print(
            f"median {np.median(heard) / 16:.0f} ms;",
            f"phrase cut in {sum(n > SPAN - AFTER for n in spans)}",
        )
        print(
            "  there, missed T / teacher:",
            [
                (
                    round(100 * lost[some, i].mean(), 1),
                    round(100 * (words[some, i] > cut).mean(), 1),
                )
                for i in (1, 3)
            ],
        )


if __name__ == "__main__":
    task, *rest = sys.argv[1:]
    HOME.mkdir(parents=True, exist_ok=True)
    tasks = {
        "clips": lambda: clips(rest[0], rest[1], int(rest[2]), int(rest[3])),
        "wrong": wrong,
        "report": lambda: [
            report(w, r) for w, r in (("long", True), ("long", False), ("tight", True))
        ],
    }
    tasks[task]()

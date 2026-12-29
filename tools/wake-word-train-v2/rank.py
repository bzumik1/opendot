# SPDX-License-Identifier: MIT OR Apache-2.0
from collections import Counter, defaultdict
from functools import cache
import json
import sys

from inputs import OUT, write
from metrics import paired
import numpy as np
from replay import NOISE, SPEECH, rows
from wwt.bundle import LIMITS


@cache
def meta(panel):
    return rows(panel)


def data(key, mode, panel):
    directory = OUT / mode / key
    with np.load(directory / (panel + ".npz")) as f:
        if f["tag"].item() != (directory / "complete").read_text():
            raise ValueError("inconsistent results")
        result = f["values"]
    if len(result) != len(meta(panel)):
        raise ValueError("missing trial")
    return result


def pooled(key, mode, panels):
    values = np.concatenate([data(key, mode, p) for p in panels])
    samples = sum(r["samples"] for p in panels for r in meta(p))
    hours = (samples - values[:, :, 0].sum(0)) / 57600000
    events = values[:, :, 1].sum(0)
    return events, hours, events / hours


def grouped(groups, langs, misses):
    indices = defaultdict(list)
    for i, group in enumerate(groups):
        indices[group].append(i)
    bins = defaultdict(list)
    for _, idx in sorted(indices.items()):
        freq = Counter(langs[i] for i in idx)
        lang = min(freq, key=lambda k: (-freq[k], k))
        bucket = "cs+sk" if lang in ("cs", "sk") else "en" if lang == "en" else "other"
        bins[bucket].append(misses[idx].mean(0))
    return {k: np.mean(v, axis=0) for k, v in bins.items()}


def groups(panel):
    info = meta(panel)
    return [r["group"] for r in info], [r["lang"] for r in info]


def measures(key, mode):
    raw = data(key, mode, "raw")
    idx = [j for j, r in enumerate(meta("raw")) if not r["quarantine"]]
    if [meta("raw")[j]["id"] for j in idx] != [r["id"] for r in meta("moderate")]:
        raise ValueError("unpaired files")
    clean = raw[idx, :, 1] == 0
    moderate = data(key, mode, "moderate")[:, :, 1] == 0
    misses = (clean.astype(float) + moderate) / 2
    bins = grouped(*groups("moderate"), misses)
    timed = data(key, mode, "timed")
    latency = timed[:, :, 2].astype(float) / 16
    lost = latency >= 2**26
    latency[lost] = np.nan
    speakers = defaultdict(list)
    for j, r in enumerate(meta("timed")):
        speakers[r["group"]].append(j)
    macro = np.mean([lost[v].mean(0) for v in speakers.values()], axis=0)
    events, hours, speech = pooled(key, mode, SPEECH)
    metrics = {
        "clean_no_hit": clean.mean(0),
        "moderate_no_hit": moderate.mean(0),
        "pooled": misses.mean(0),
        "worst": np.max(list(bins.values()), axis=0),
        **bins,
        "missed_clear": lost.mean(0),
        "macro": macro,
        "speech_false_accepts_per_hour": speech,
        "events": events,
        "armed": hours,
        "further_hits": (timed[:, :, 1] > (~lost).astype(int)).mean(0),
        "latency_p95_ms": np.array(
            [
                np.percentile(v[np.isfinite(v)], 95) if np.isfinite(v).any() else np.nan
                for v in latency.T
            ]
        ),
    }
    if mode == "sweep":
        metrics["similar_accepted"] = (data(key, mode, "similar")[:, :, 1] > 0).mean(0)
        metrics["noise_false_accepts_per_hour"] = pooled(key, mode, NOISE)[2]
    return misses, metrics


def qualify(values, c, paired_mode):
    limits = (
        {"speech_false_accepts_per_hour": 2.0, "latency_p95_ms": 500.0}
        if paired_mode
        else {**LIMITS, "speech_false_accepts_per_hour": 0.10, "macro": 0.15}
    )
    reasons = [k for k, v in limits.items() if values[k] is None or values[k] > v]
    if not paired_mode and not 128 <= c <= 254:
        reasons.append("cutoff")
    return reasons


def choose(candidates, observations, labels):
    eligible = sorted(k for k, r in candidates.items() if not r["failed"])
    if not eligible:
        return None
    x = np.column_stack([observations[k] for k in eligible])
    results = paired(*labels, x, np.ones_like(x), selection=True)
    if not results["complete_bins"]:
        raise ValueError("insufficient groups")
    draws = results["worst_draws"]
    anchor = min(range(len(eligible)), key=lambda i: (draws[0, i], x[:, i].sum(), eligible[i]))
    delta = draws - draws[:, anchor : anchor + 1]
    sigma = delta[1:].std(0, ddof=1)
    tied = []
    for i, k in enumerate(eligible):
        r = candidates[k]
        r.update(anchor=eligible[anchor], se=float(sigma[i]), tied=bool(delta[0, i] <= sigma[i]))
        if r["tied"]:
            tied.append((r["pooled"], r["mac"], r["step"], -r["cutoff"], k))
    return min(tied)[-1]


def rank(keys, standalone=None):
    candidates, observations, flags = {}, {}, {}
    mode = "sweep" if standalone is None else "paired"
    for key in keys:
        model, step = key.rsplit("-", 1)
        misses, stats = measures(key, mode)
        if mode == "sweep":
            _, floating = measures(key, "float")
            flags[key] = {}
            for metric, threshold in (
                ("missed_clear", 0.01),
                ("clean_no_hit", 0.01),
                ("moderate_no_hit", 0.01),
                ("speech_false_accepts_per_hour", 0.02),
            ):
                diff = stats[metric][128:255] - floating[metric]
                flags[key][metric] = {
                    "maximum": float(diff.max()),
                    "cutoffs": (np.flatnonzero(diff > threshold) + 128).tolist(),
                }
        for i, col in enumerate(misses.T):
            c = i if mode == "sweep" else 64 + i
            name = f"{key}@{c:03}"
            r = {k: float(v[i]) if np.isfinite(v[i]) else None for k, v in stats.items()}
            r.update(model=key, step=int(step), mac=47536 if model == "T" else 173648, cutoff=c)
            r["failed"] = qualify(r, c, mode == "paired")
            observations[name] = col
            candidates[name] = r
    write(OUT / (mode + "-precheck.json"), {"candidates": candidates, "regressions": flags})
    if mode == "sweep" and any(v["cutoffs"] for f in flags.values() for v in f.values()):
        review = OUT / "quantization-review.json"
        if not review.exists() or json.loads(review.read_bytes())["regressions"] != flags:
            print("review required", flags)
            return
    winner = choose(candidates, observations, groups("moderate"))
    if mode == "paired" and winner:
        baseline = candidates[f"{keys[0]}@{standalone:03}"]
        if (
            candidates[winner]["worst"] >= baseline["worst"]
            and candidates[winner]["pooled"] >= baseline["pooled"]
        ):
            winner = None
    selection = {"winner": winner, "candidates": candidates, "regressions": flags}
    write(OUT / (mode + "-selection.json"), selection)
    print(mode, winner, candidates.get(winner), sum(not r["failed"] for r in candidates.values()))


if __name__ == "__main__":
    if sys.argv[1] == "paired":
        rank([sys.argv[2]], int(sys.argv[3]))
    else:
        rank(sys.argv[1:])

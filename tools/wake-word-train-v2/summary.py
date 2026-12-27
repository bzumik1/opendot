# SPDX-License-Identifier: MIT OR Apache-2.0
from collections import defaultdict
import json

from breath import GAPS
from inputs import BASE, OUT, write
from metrics import paired, poisson, match
import numpy as np
from rank import data, meta
from replay import NOISE, SPEECH


def summarize(rows, values):
    return paired(
        [r["group"] for r in rows], [r["lang"] for r in rows], values, np.ones_like(values)
    )


def count(row, n):
    return len(row["answers"][n]["events"])


def report(points):
    names = ["stock", "r2", *points]
    result = {"names": names}

    def raw(panel):
        candidate = [data(k, "sweep", panel)[:, p["cutoff"]] for k, p in points.items()]
        rows = meta(panel)
        events = np.column_stack(
            [[count(r, n) for r in rows] for n in names[:2]] + [a[:, 1] for a in candidate]
        )
        return rows, candidate, events

    misses = []
    for panel in ("raw", "moderate", "severe", "overlap", "timed", "room", "similar"):
        rows, values, events = raw(panel)
        if panel == "raw":
            idx = [j for j, r in enumerate(rows) if not r["quarantine"]]
            rows = [rows[j] for j in idx]
            events = events[idx]
            result["multiple"] = np.sum(events > 1, axis=0).tolist()
        metric = events == 0
        if panel == "similar":
            metric = events > 0
        if panel in ("timed", "room"):
            latencies = []
            for n in names[:2]:
                latencies.append(
                    np.array(
                        [
                            match(
                                [(r["start"], r["end"])], [e[0] for e in r["answers"][n]["events"]]
                            )["latencies"][0]
                            for r in rows
                        ],
                        float,
                    )
                )
            for arr in values:
                lat = arr[:, 2] / 16
                lat[lat >= 2**26] = np.nan
                latencies.append(lat)
            metric = np.isnan(np.column_stack(latencies))
            result[panel + "_time"] = {
                "strays": np.sum(events > (~metric).astype(int), axis=0).tolist(),
                "by300": [int(np.sum(x <= 300)) for x in latencies],
                "ms": [np.nanpercentile(x, [50, 95, 99]).tolist() for x in latencies],
            }
        if panel in ("raw", "moderate"):
            misses.append(metric.astype(float))
        result[panel] = summarize(rows, metric)
        result[panel]["against_r2"] = summarize(rows, metric[:, 1:])["pooled"]
    rows = meta("moderate")
    result["proxy"] = paired(
        [r["group"] for r in rows],
        [r["lang"] for r in rows],
        np.mean(misses, axis=0),
        np.ones_like(misses[0]),
        selection=True,
    )
    result["proxy"].pop("worst_draws")
    rows, _, events = raw("breath")
    files = defaultdict(dict)
    for r, value in zip(rows, events, strict=True):
        files[r["parent"]][r["phase"], r["gap"]] = (r, value)
    parents = [v[0, "alone"][0] for v in files.values()]
    hits = np.asarray([[[v[p, g][1] > 0 for g in GAPS] for p in range(12)] for v in files.values()])
    no = 1 - hits.mean(1)
    result["breath"] = {g: summarize(parents, no[:, j])["pooled"] for j, g in enumerate(GAPS)}
    result["immediate"] = {
        "lost": np.sum(hits[:, :, 0] & ~hits[:, :, 1], axis=(0, 1)).tolist(),
        "gained": np.sum(~hits[:, :, 0] & hits[:, :, 1], axis=(0, 1)).tolist(),
        "penalty": [
            summarize(parents, no[:, [0, 1], i])["pooled"]["delta"][0] for i in range(len(names))
        ],
    }
    pools = {}
    readers = json.loads((BASE / "speech-validate-dev.json").read_bytes())
    for panel in (*SPEECH, *NOISE):
        rows, values, events = raw(panel)
        disabled = np.column_stack(
            [[r["answers"][n]["disabled"] for r in rows] for n in names[:2]]
            + [a[:, 0] for a in values]
        )
        samples = np.asarray([r["samples"] for r in rows])[:, None]
        groups = [
            readers[j]["group"] if panel == "speech" else r["group"] for j, r in enumerate(rows)
        ]
        pools[panel] = (events, (samples - disabled) / 57600000, groups, [r["lang"] for r in rows])
    for name, panels in (
        ("en", SPEECH[:3]),
        ("cs", SPEECH[3:]),
        ("speech", SPEECH),
        ("noise", NOISE),
    ):
        events, hours, groups, langs = [
            np.concatenate(v) for v in zip(*(pools[p] for p in panels), strict=True)
        ]
        result[name] = [
            poisson(int(k), float(h)) for k, h in zip(events.sum(0), hours.sum(0), strict=True)
        ]
        if name == "speech":
            result["rates"] = paired(groups, langs, events, hours)["pooled"]
    return result


if __name__ == "__main__":
    points = json.loads((OUT / "points.json").read_bytes())
    write(OUT / "summary.json", report(points))

from collections import Counter, defaultdict
import math

import numpy as np


def poisson_mean(k, tail):
    if k == 0:
        return -math.log(tail)

    def cdf(x):
        terms = [i * math.log(x) - math.lgamma(i + 1) - x for i in range(k + 1)]
        peak = max(terms)
        return math.exp(peak) * math.fsum(math.exp(t - peak) for t in terms)

    lo, hi = 0.0, max(1.0, float(k))
    while cdf(hi) > tail:
        hi *= 2
    for _ in range(64):
        mid = (lo + hi) / 2
        if cdf(mid) > tail:
            lo = mid
        else:
            hi = mid
    return hi


def poisson(k, hours):
    if k < 0 or int(k) != k or hours <= 0 or not math.isfinite(hours):
        raise ValueError("invalid exposure")
    return dict(
        events=int(k),
        hours=hours,
        rate=k / hours,
        upper=poisson_mean(k, 0.05) / hours,
        ci=[poisson_mean(k - 1, 0.975) / hours if k else 0.0, poisson_mean(k, 0.025) / hours],
    )


def match(spans, events, complete=False):
    if any(a >= b for a, b in spans) or any(b > c for (_, b), (c, _) in zip(spans, spans[1:])):
        raise ValueError("unordered or overlapping attempts")
    remaining = sorted(events)
    latencies = []
    early = []
    for a, b in spans:
        left, right = (b - 2400, b + 8000) if complete else ((a + b) // 2 + 1, b + 16000)
        early.extend(t for t in remaining if a <= t < left)
        hit = next((t for t in remaining if left <= t <= right), None)
        if hit is None:
            latencies.append(None)
        else:
            remaining.remove(hit)
            latencies.append((hit - b) / 16)
    return dict(
        latencies=latencies,
        extras=remaining,
        early=early,
        by300=sum(v is not None and v <= 300 for v in latencies),
    )


def bucket(lang):
    return lang if lang in ("cs", "en") else "other"


def interval(value, draws):
    return dict(
        value=float(value),
        ci=np.percentile(draws, [2.5, 97.5]).tolist(),
        upper=float(np.percentile(draws, 95)),
    )


def paired(groups, languages, counts, exposure, draws=10000, seed=26001226, selection=False):
    counts, exposure = np.asarray(counts, float), np.asarray(exposure, float)
    if (
        counts.ndim != 2
        or counts.shape != exposure.shape
        or len(counts) != len(groups)
        or not len(groups)
    ):
        raise ValueError("need aligned paired observations")
    if len(languages) != len(groups) or np.any(exposure < 0) or np.any(counts < 0):
        raise ValueError("bad denominator or labels")
    indices = defaultdict(list)
    for i, g in enumerate(groups):
        indices[g].append(i)
    strata = defaultdict(list)
    for g, ids in sorted(indices.items()):
        freq = Counter(languages[i] for i in ids)
        strata[min(freq, key=lambda x: (-freq[x], x))].append(ids)
    rng = np.random.default_rng(seed)
    sums = np.zeros((draws + 1, 2, counts.shape[1]))
    macros = defaultdict(list)
    for lang, blocks in sorted(strata.items()):
        values = np.array([[counts[b].sum(0), exposure[b].sum(0)] for b in blocks])
        sums[0] += values.sum(0)
        valid = np.all(values[:, 1] > 0, axis=1)
        ratios = np.divide(
            values[:, 0], values[:, 1], where=valid[:, None], out=np.zeros_like(values[:, 0])
        )
        totals = np.zeros((draws + 1, counts.shape[1] + 1))
        augmented = np.column_stack((ratios, valid))
        totals[0] = augmented.sum(0)
        for start in range(1, draws + 1, 256):
            end = min(start + 256, draws + 1)
            picks = rng.integers(len(blocks), size=(end - start, len(blocks)))
            sums[start:end] += values[picks].sum(1)
            totals[start:end] = augmented[picks].sum(1)
        key = "cs+sk" if selection and lang in ("cs", "sk") else bucket(lang)
        macros[key].append(totals)
    if np.any(sums[0, 1] <= 0):
        raise ValueError("no exposure")
    values = sums[:, 0] / np.where(sums[:, 1] > 0, sums[:, 1], np.nan)
    values = values[np.all(np.isfinite(values), axis=1)]
    if not any(counts.sum(0)):
        values = values[:1]

    def summarize(v):
        if len(v) < 2:
            return dict(point=v[0].tolist(), intervals=None)
        return dict(
            point=v[0].tolist(),
            intervals=[interval(r[0], r[1:]) for r in v.T],
            delta=[interval(r[0], r[1:]) for r in (v[:, 1:] - v[:, :1]).T],
        )

    result = dict(groups=len(indices), pooled=summarize(values))
    if np.all(exposure == 1):
        totals = {k: np.sum(v, axis=0) for k, v in macros.items()}
        bins = {k: v[:, :-1] / v[:, -1:] for k, v in totals.items()}
        total = np.sum(list(totals.values()), axis=0)
        result["macro"] = summarize(total[:, :-1] / total[:, -1:])
        result["bins"] = {k: summarize(v) for k, v in bins.items()}
        result["worst"] = summarize(np.max(list(bins.values()), axis=0))
        result["complete_bins"] = len(bins) == 3
        if selection:
            result["groups_by_bucket"] = {k: int(v[0, -1]) for k, v in totals.items()}
            result["worst_draws"] = np.max(list(bins.values()), axis=0)
    return result


def percentiles(values):
    return np.percentile(values, [50, 95, 99]).tolist() if len(values) else None


def timing(rows, names, complete):
    answers = [
        [
            match([(r["start"], r["end"])], [e[0] for e in r["answers"][n]["events"]], complete)
            for n in names
        ]
        for r in rows
    ]
    lat = np.array([[a["latencies"][0] for a in row] for row in answers], float)
    both = np.all(np.isfinite(lat), axis=1)
    common = lat[both]
    means = None
    if len(common):
        kept = [r for r, ok in zip(rows, both) if ok]
        offset = 1 - min(0, common.min())
        means = paired(
            [r.get("group", str(i)) for i, r in enumerate(kept)],
            [r.get("lang", "en") for r in kept],
            common + offset,
            np.ones_like(common),
        )["pooled"]["delta"]
    return dict(
        miss=np.isnan(lat),
        latency=[percentiles(x[np.isfinite(x)]) for x in lat.T],
        common_hits=len(common),
        mean_delta=means,
        common_delta=[percentiles(x - common[:, 0]) for x in common.T[1:]],
        by300=np.sum(lat <= 300, axis=0).tolist(),
        stray_files=[sum(bool(a["extras"]) for a in col) for col in zip(*answers)],
        prefix_fires=[sum(len(a["early"]) for a in col) for col in zip(*answers)],
    )


def block_sensitivity(rows, counts, hours):
    groups = defaultdict(list)
    for i, row in enumerate(rows):
        groups[row["group"]].append(i)
    rates = []
    for ids in groups.values():
        remaining = hours.sum(0) - hours[ids].sum(0)
        if np.all(remaining > 0):
            rates.append((counts.sum(0) - counts[ids].sum(0)) / remaining)
    return np.array([np.min(rates, axis=0), np.max(rates, axis=0)]).T.tolist() if rates else None


def selection_proxy(raw, moderate, names):
    noise = {r["id"]: r for r in moderate}
    if len(raw) != len(noise) or len(moderate) != len(raw):
        raise ValueError("unpaired panels")
    misses = []
    for r in raw:
        other = noise.pop(r["id"])
        if (r["group"], r["lang"]) != (other["group"], other["lang"]):
            raise ValueError("unpaired groups")
        misses.append(
            [sum(not row["answers"][name]["events"] for row in (r, other)) / 2 for name in names]
        )
    summary = paired(
        [r["group"] for r in raw],
        [r["lang"] for r in raw],
        misses,
        np.ones_like(misses),
        selection=True,
    )
    draws = summary.pop("worst_draws")
    pooled = np.sum(misses, axis=0)
    anchor = min(range(len(names)), key=lambda i: (draws[0, i], pooled[i], names[i]))
    delta = draws - draws[:, anchor : anchor + 1]
    se = np.std(delta[1:], axis=0, ddof=1)
    summary.update(
        anchor=names[anchor], paired_se=se.tolist(), within_one_se=(delta[0] <= se).tolist()
    )
    return summary

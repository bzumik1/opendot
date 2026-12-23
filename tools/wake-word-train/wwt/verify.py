# SPDX-License-Identifier: MIT OR Apache-2.0
import math
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager

from . import contract, harness
from . import manifest as manifests
from .bank import Bank
from .common import (
    dump_json,
    keys,
    load_json,
    read_regular,
    require,
    sha256,
    write_atomic,
)

RATE = 16000
KINDS = ("positive", "near_miss", "speech", "noise")
GRACE = RATE
WARM_UP = RATE
CHUNK_SAMPLES = 1800 * RATE


def bank_name(split, kind):
    return f"verify-{split}-{kind}"


def _chunks(bank):
    chunk, size = [], 0
    for index, item in enumerate(bank.items):
        if chunk and size + item["length"] > CHUNK_SAMPLES:
            yield chunk
            chunk, size = [], 0
        chunk.append(index)
        size += item["length"]
    if chunk:
        yield chunk


def run_bank(binary, model, digest, cutoff, bank, workers):
    def work(clips):
        return harness.detect(binary, model, digest, cutoff, clips)

    answers, summaries = [], []
    chunks = list(_chunks(bank))
    with ThreadPoolExecutor(workers) as pool:
        for start in range(0, len(chunks), workers):
            some = chunks[start : start + workers]
            clips = [[bank.read(index) for index in chunk] for chunk in some]
            for lines, summary in pool.map(work, clips):
                answers += lines
                summaries.append(summary)
    for item, answer in zip(bank.items, answers, strict=True):
        require(answer["samples"] == item["length"], "the harness mixed up the clips")
    return answers, summaries


def percentile(values, share):
    if not values:
        return None
    ordered = sorted(values)
    return ordered[max(0, math.ceil(share * len(ordered)) - 1)]


def share_bound(count, total, z=1.644854):
    if not total:
        return None
    rate = count / total
    middle = rate + z * z / (2 * total)
    spread = z * math.sqrt(rate * (1 - rate) / total + z * z / (4 * total * total))
    return min(1.0, (middle + spread) / (1 + z * z / total))


def rate_bound(count, hours, level=0.05):
    if not hours:
        return None
    low, high = 0.0, count + 20 + 10 * math.sqrt(count + 1)
    for _ in range(100):
        mean = (low + high) / 2
        term = total = math.exp(-mean)
        for step in range(1, count + 1):
            term *= mean / step
            total += term
        if total > level:
            low = mean
        else:
            high = mean
    return high / hours


def rounded(value):
    return None if value is None else round(value, 4)


def score_positives(items, answers):
    missed, stray, latencies = 0, 0, []
    for item, answer in zip(items, answers, strict=True):
        middle = (item["start"] + item["end"]) // 2
        hits = [
            end
            for end, _ in answer["detections"]
            if middle < end <= item["end"] + GRACE
        ]
        stray += len(answer["detections"]) - min(len(hits), 1)
        if hits:
            latencies.append((hits[0] - item["end"]) * 1000 / RATE)
        else:
            missed += 1
    return {
        "clips": len(items),
        "missed": missed,
        "false_rejects": rounded(missed / len(items)) if items else None,
        "false_rejects_bound": rounded(share_bound(missed, len(items))),
        "stray": stray,
        "stray_share": rounded(stray / len(items)) if items else None,
        "latency_ms": {
            "median": percentile(latencies, 0.5),
            "p95": percentile(latencies, 0.95),
            "max": max(latencies, default=None),
        },
    }


def score_near_misses(items, answers):
    accepted = sum(1 for answer in answers if answer["detections"])
    by_text = {}
    for item, answer in zip(items, answers, strict=True):
        entry = by_text.setdefault(item.get("text", ""), [0, 0])
        entry[0] += bool(answer["detections"])
        entry[1] += 1
    return {
        "clips": len(items),
        "accepted": accepted,
        "near_miss_accepts": rounded(accepted / len(items)) if items else None,
        "near_miss_accepts_bound": rounded(share_bound(accepted, len(items))),
        "by_text": {
            name: by_text[name] for name in sorted(by_text) if by_text[name][0]
        },
    }


def score_negatives(items, answers):
    hours = sum(max(0, item["length"] - WARM_UP) for item in items) / RATE / 3600
    count = sum(len(answer["detections"]) for answer in answers)
    return {
        "hours": rounded(hours),
        "accepted": count,
        "false_accepts_per_hour": rounded(count / hours) if hours else None,
        "false_accepts_per_hour_bound": rounded(rate_bound(count, hours)),
    }


SCORES = {
    "positive": score_positives,
    "near_miss": score_near_misses,
    "speech": score_negatives,
    "noise": score_negatives,
}


def measure(binary, model, digest, cutoff, banks, workers, kinds=KINDS):
    result, summaries = {}, []
    for kind in kinds:
        answers, some = run_bank(binary, model, digest, cutoff, banks[kind], workers)
        result[kind] = SCORES[kind](banks[kind].items, answers)
        summaries += some
    hours = sum(result[kind]["hours"] for kind in kinds if "hours" in result[kind])
    count = sum(result[kind]["accepted"] for kind in kinds if "hours" in result[kind])
    result["negative"] = {
        "hours": rounded(hours),
        "accepted": count,
        "false_accepts_per_hour": rounded(count / hours) if hours else None,
        "false_accepts_per_hour_bound": rounded(rate_bound(count, hours)),
    }
    return result, summaries


def meets(result, acceptance):
    checks = {
        "false_rejects": (
            result["positive"]["false_rejects"],
            acceptance["false_rejects"],
        ),
        "false_accepts_per_hour": (
            result["negative"]["false_accepts_per_hour"],
            acceptance["false_accepts_per_hour"],
        ),
        "noise_accepts_per_hour": (
            result["noise"]["false_accepts_per_hour"],
            acceptance["noise_accepts_per_hour"],
        ),
        "stray": (result["positive"]["stray_share"], acceptance["stray"]),
        "near_miss_accepts": (
            result["near_miss"]["near_miss_accepts"],
            acceptance["near_miss_accepts"],
        ),
        "latency_p95_ms": (
            result["positive"]["latency_ms"]["p95"],
            acceptance["latency_p95_ms"],
        ),
    }
    return {
        name: {
            "value": value,
            "limit": limit,
            "passed": value is not None and value <= limit,
        }
        for name, (value, limit) in checks.items()
    }


def within(facts, memory, factor, budgets):
    checks = {
        "model_bytes": (facts["bytes"], budgets["model_bytes"]),
        "detector_bytes": (memory, budgets["detector_bytes"]),
        "macs_per_second": (facts["macs_per_second"], budgets["macs_per_second"]),
    }
    result = {
        name: {"value": value, "limit": limit, "passed": value <= limit}
        for name, (value, limit) in checks.items()
    }
    speed = budgets["real_time_factor"]
    result["real_time_factor"] = {"limit": speed, "passed": factor >= speed}
    return result


def choose(results, recipe):
    limits = recipe["acceptance"] | recipe["selection"]
    ranked, told = [], []
    for cutoff, result in sorted(results.items()):
        checks = meets(result, limits)
        over = [
            f"{name} {check['value']}"
            for name, check in checks.items()
            if not check["passed"]
        ]
        if over:
            told.append(f"{cutoff}: {', '.join(over)}")
            continue
        missed = result["positive"]["false_rejects"]
        accepts = result["negative"]["false_accepts_per_hour"]
        near = result["near_miss"]["near_miss_accepts"]
        ranked.append((missed, accepts, near, -cutoff))
    require(ranked, "no cutoff is within the limits on validation; " + "; ".join(told))
    return -min(ranked)[-1]


@contextmanager
def open_banks(directory, split):
    banks = {}
    try:
        for kind in KINDS:
            banks[kind] = Bank(directory, bank_name(split, kind))
        yield banks
    finally:
        for bank in banks.values():
            bank.close()


def run(recipe, model, prepared, binary, workers, cutoff=None):
    data = read_regular(model, contract.MODEL_LIMIT)
    digest = sha256(data)
    facts = contract.inspect(data)
    sweep, digests = {}, {}
    if cutoff is None:
        with open_banks(prepared, "validate") as banks:
            for value in recipe["cutoffs"]:
                sweep[value], _ = measure(binary, model, digest, value, banks, workers)
            digests["validate"] = {kind: banks[kind].sha256 for kind in KINDS}
        cutoff = choose(sweep, recipe)
    with open_banks(prepared, "test") as banks:
        result, summaries = measure(binary, model, digest, cutoff, banks, workers)
        digests["test"] = {kind: banks[kind].sha256 for kind in KINDS}
    audio = sum(summary["audio_s"] for summary in summaries)
    compute = sum(summary["compute_s"] for summary in summaries)
    factor = audio / compute if compute else 0.0
    memory = max(summary["memory"] for summary in summaries)
    acceptance = meets(result, recipe["acceptance"])
    budgets = within(facts, memory, factor, recipe["budgets"])
    checks = {**acceptance, **budgets}
    return {
        "schema": 1,
        "model_sha256": digest,
        "recipe": manifests.digest(recipe),
        "cutoff": cutoff,
        "contract": facts,
        "detector_bytes": memory,
        "banks": digests,
        "validate": {str(value): sweep[value] for value in sorted(sweep)},
        "test": result,
        "checks": checks,
        "passed": all(check["passed"] for check in checks.values()),
        "timing": {
            "audio_s": round(audio, 1),
            "compute_s": round(compute, 3),
            "real_time_factor": round(factor, 1),
            "slowest_step_ms": max(summary["slowest_step_ms"] for summary in summaries),
        },
    }


REPORT_KEYS = (
    "schema",
    "model_sha256",
    "recipe",
    "cutoff",
    "contract",
    "detector_bytes",
    "banks",
    "validate",
    "test",
    "checks",
    "passed",
    "timing",
)


def write_report(path, report):
    write_atomic(path, dump_json(report))


def load_report(path):
    report = load_json(path)
    keys(report, REPORT_KEYS, (), "the report")
    require(report["schema"] == 1, "the report has another schema")
    return report


def repeatable(report):
    return {name: value for name, value in report.items() if name != "timing"}

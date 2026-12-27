from collections import Counter, defaultdict
from contextlib import ExitStack
import json
from pathlib import Path
import time

from corpus import intervals
from freeze import checked, sha
from inputs import BIN, HERE, OUT, ROUND, digest, recording, training_rows, write
from labels import label, load_asr
import numpy as np
from runtime import Process

ASR = (
    Path.home()
    / ".cache/huggingface/hub/models--Systran--faster-whisper-small.en/snapshots"
    / "d1d751a5f8271d482d14ca55d9e2deeebbae577f"
)
DETECTORS = {
    "stock128": (
        "/workspace/od-wakeword/try-stock/okay_nabu.tflite",
        "0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891",
        "128",
    ),
    "r290": (
        "/workspace/od-wakeword2/run/model/model.tflite",
        "d33fae9b25489fa501fae9f3855934cc4090be8162f250fd12bad648c2706798",
        "90",
    ),
}
CACHE = "c720599ca8a3f766c38a81edc1023d6ac467a272c54c62bcc4683383e33c231a"


def agreement(spans, hits, length, rescue):
    stock, r2 = ([e for e, _ in hits[q]] for q in DETECTORS)
    silent = not stock and not r2
    found = {}

    def within(ends, a, b):
        return [e for e in ends if a + 3200 <= e <= b + 8000]

    for i, (a, b) in enumerate(spans):
        pairs = [
            (abs(x - y), x, y)
            for x in within(stock, a, b)
            for y in within(r2, a, b)
            if abs(x - y) <= 5120
        ]
        if pairs:
            _, x, y = min(pairs)
            stock.remove(x)
            r2.remove(y)
            found[i] = min(length, b + 1920, max(x, y) + 1920), "paired"
    for i, (a, b) in enumerate(spans):
        if i in found:
            continue
        alone = within(stock, a, b)
        if alone and not within(r2, a, b):
            x = min(alone, key=lambda e: abs(e - b))
            stock.remove(x)
            found[i] = min(length, b + 1920, x + 1920), "stock"
        elif silent and rescue(a, b):
            found[i] = b, "asr"
    return [
        [max(0, spans[i][0] - 1920, stop - 27840), stop, method]
        for i, (stop, method) in sorted(found.items())
    ]


def build(banks):
    start = time.monotonic()
    part, rows = training_rows(banks)
    cache = {r["id"]: r for r in map(json.loads, checked(ROUND / "hits.jsonl", CACHE).splitlines())}
    if not cache.keys() <= rows.keys():
        raise ValueError("foreign evidence")
    tag = sha(
        "".join(
            map(digest, [HERE / "evidence.py", HERE / "inputs.py", OUT / "banks.json", BIN])
        ).encode()
    )
    path = OUT / "evidence.json"
    state = json.loads(path.read_bytes()) if path.exists() else {"tag": tag, "files": {}}
    if state["tag"] != tag:
        raise ValueError("label inputs changed")
    files = state["files"]
    asr = None
    detectors = {}
    with ExitStack() as stack:
        for key, row in sorted(rows.items()):
            if key in files:
                continue

            def read(key=key):
                return recording(part, rows, banks, key)

            if key in cache:
                record = cache[key]
                if (record["lang"], record["group"]) != (row["lang"], row["group"]):
                    raise ValueError("evidence metadata")
                spans, hits, n = record["spans"], record["hits"], record["n"]
            else:
                if not detectors:
                    for name, args in DETECTORS.items():
                        detectors[name] = Process([BIN, "detect", *args])
                        stack.callback(detectors[name].close)
                raw = read()
                n = len(raw)
                spans = [
                    [r["start"], r["end"]]
                    for r in intervals(raw)
                    if 5600 <= r["end"] - r["start"] <= 40000
                ]
                padded = np.pad(raw, (32000, 16000))
                hits = {
                    q: [[e - 32000, v] for e, v in d.score(padded)["events"]]
                    for q, d in detectors.items()
                }

            def rescue(a, b, read=read):
                nonlocal asr
                if asr is None:
                    asr = load_asr(ASR)
                return label(asr, np.pad(read()[max(0, a - 1920) : b + 1920], 4800))["asr"]

            files[key] = {"spans": spans, "accepted": agreement(spans, hits, n, rescue)}
            if len(files) % 500 == 0 or time.monotonic() - start > 1020:
                write(path, state)
                print("labels", len(files), round(time.monotonic() - start, 1))
                if time.monotonic() - start > 1020:
                    return
    write(path, state)
    stats = defaultdict(Counter)
    sessions = defaultdict(set)
    kept = defaultdict(set)
    labels = {}
    for key, record in files.items():
        row = rows[key]
        lang = row["lang"]
        sessions[lang].add(row["group"])
        accepted = record["accepted"]
        stats[lang].update(
            files=1,
            kept=len(accepted),
            dropped=len(record["spans"]) - len(accepted),
            rescued=sum(m == "asr" for _, _, m in accepted),
            stock=sum(m == "stock" for _, _, m in accepted),
        )
        if accepted:
            kept[lang].add(row["group"])
            labels[key] = [r[:2] for r in accepted]
    for lang in stats:
        stats[lang].update(
            kept_sessions=len(kept[lang]), dropped_sessions=len(sessions[lang] - kept[lang])
        )
    write(OUT / "retention.json", stats)
    write(OUT / "labels.json", labels)
    print("retention", sum(stats.values(), Counter()), round(time.monotonic() - start, 1))

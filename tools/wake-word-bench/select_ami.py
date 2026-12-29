from bisect import bisect_right
from collections import defaultdict
import json
from pathlib import Path
import sys

from freeze import sha
from sdm import shards


def disjoint(rows):
    ordered = sorted(rows, key=lambda x: (x["b"], x["a"], x["shard"]))
    edges = [r["b"] for r in ordered]
    best = [0]
    prev = []
    for i, row in enumerate(ordered):
        if row["b"] - row["a"] != row["samples"] or row["samples"] <= 0:
            raise ValueError("invalid timeline")
        j = bisect_right(edges, row["a"], hi=i)
        score = best[j] + row["samples"]
        prev.append(j if score > best[-1] else None)
        best.append(max(best[-1], score))
    chosen = []
    i = len(ordered)
    while i:
        i -= 1
        if prev[i] is not None:
            chosen.append(ordered[i])
            i = prev[i]
    return chosen[::-1]


def select(root):
    base = root / "run/bench"
    groups = defaultdict(list)
    for i in range(len(shards(root / "dl/astra"))):
        path = base / f"sdm{i}.jsonl"
        for row in map(json.loads, path.read_text().splitlines()):
            if row["shard"] != i:
                raise ValueError("wrong shard")
            groups[row["meeting"]].append(row)
    samples = 0
    kept = []
    seen = set()
    for key in sorted(groups, key=lambda s: sha(s.encode())):
        for row in disjoint(groups[key]):
            if row["pcm"] in seen:
                continue
            seen.add(row["pcm"])
            kept.append(row)
            samples += row["samples"]
        if samples >= 70 * 57600000:
            break
    data = "".join(json.dumps(r, sort_keys=True) + "\n" for r in kept).encode()
    file = base / "ami.jsonl"
    if file.exists() and file.read_bytes() != data:
        raise ValueError("move previous inventory before selecting segments")
    file.write_bytes(data)
    print(len(kept), len({r["meeting"] for r in kept}), samples / 57600000, sha(data))


if __name__ == "__main__":
    select(Path(sys.argv[1]))

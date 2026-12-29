from collections import Counter
import json
from pathlib import Path
import sys
from statistics import median

from corpus import SPLIT
from freeze import checked, sha
from metrics import poisson


def exposure(rows, source, seen):
    spans = []
    groups = set()
    prior = {}
    excluded = Counter()
    for r in rows:
        if "excluded" in r:
            excluded[r["excluded"]] += 1
            continue
        if r["pcm"] in seen:
            raise ValueError("duplicate recording")
        seen.add(r["pcm"])
        if source == "sonyc" and r["reserved"]:
            continue
        if source == "ami" and "shard" in r:
            key = r["meeting"]
            if r["a"] < prior.get(key, 0) or r["b"] - r["a"] != r["samples"]:
                raise ValueError("overlapping or invalid AMI timeline")
            prior[key] = r["b"]
        if source == "vox":
            if r["a"] < prior.get(r["session"], -1):
                raise ValueError("overlap")
            prior[r["session"]] = r["b"]
        if "segments" in r:
            last = 0
            for a, b in r["segments"]:
                if not last <= a < b <= r["samples"]:
                    raise ValueError("meeting timeline")
                last = b
                spans.append(b - a)
        else:
            spans.append(r["samples"])
        groups.add(r.get("group", r["id"][:6] if source == "ami" else r["id"]))
    hours = sum(spans) / 57600000
    best = sum(max(0, n - 16320) for n in spans) / 57600000
    return dict(
        blocks=len(groups),
        recordings=len({r.get("meeting", r["id"]) for r in rows if "excluded" not in r}),
        excluded=excluded,
        sessions=len(spans),
        hours=hours,
        median_seconds=median(spans) / 16000,
        max_armed=best,
        best_zero_upper=poisson(0, best)["upper"],
    )


def audit(base):
    split = list(map(json.loads, checked(base / "split.jsonl", SPLIT).splitlines()))
    seen = {r["pcm_sha256"] for r in split if r["pcm_sha256"]}
    results = {}
    days = set()
    for source in ("vox", "vox-dev", "vox-cal", "sonyc", "icsi", "ami"):
        data = (base / (source + ".jsonl")).read_bytes()
        rows = list(map(json.loads, data.splitlines()))
        if source == "sonyc":
            if {r["group"] for r in rows if r["reserved"]} & {
                r["group"] for r in rows if not r["reserved"]
            }:
                raise ValueError("sensor overlap")
            rows = [r for r in rows if not r["reserved"]]
        kind = source
        if source.startswith("vox"):
            kind = "vox"
            groups = {r["group"] for r in rows}
            if groups & days:
                raise ValueError("day overlap")
            days.update(groups)
            rows.sort(key=lambda r: (r["session"], r["a"]))
        results[source] = dict(exposure(rows, kind, seen), sha256=sha(data))
    return results


if __name__ == "__main__":
    print(json.dumps(audit(Path(sys.argv[1])), indent=2))

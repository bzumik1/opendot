import hashlib
import json
from collections import Counter, defaultdict
from itertools import combinations
from pathlib import Path
import sys

PARTS = ("train", "dev", "cal", "test")
HELD = {"fi", "el", "uk"}
PINS = {
    "dl/selected.jsonl": "fd8daf588b4cddf98062b9fad5d5b6609e95c0b6b084bddf3357702a335663c3",
    "dl/nabu_meta.json": "9d1dd983ac606b6957cf06dc9e1ecbf48ec6b44c138948f9f891bb12eda4ae63",
    "run/inventory/facts.jsonl": "d008f7351ab997e3f2c944543ecaf6e4a7149f470ae3c4638deadc8a301a8e61",
    "run/inventory/proposed.jsonl": "ef17c58df6f840fbfa3cb5dd6e536e19337a5093eb4f6a096511bba927f0242d",
    "run/inventory/summary.json": "d7bea7714f5cb80cf927270ca03db6d966fd1d71dc3fb0e004c89c718860eedc",
}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def checked(path, expected):
    data = path.read_bytes()
    if sha(data) != expected:
        raise ValueError(f"changed input {path.name}")
    return data


def assign(groups, facts):
    bins = defaultdict(list)
    result = {}
    for key, ids in groups.items():
        langs = Counter(facts[i]["lang"] for i in ids)
        if HELD.intersection(langs):
            result[key] = "test"
        else:
            bins[min(langs, key=lambda x: (-langs[x], x))].append(key)
    for lang, keys in bins.items():
        cuts = (55, 65, 75) if lang in ("cs", "sk") else (70, 80, 90)
        keys.sort(key=lambda k: sha(("split-v2/" + k).encode()))
        for i, key in enumerate(keys):
            result[key] = PARTS[sum(i >= round(c * len(keys) / 100) for c in cuts)]
    return result


def audit(meta, facts, rows, proposed, previous):
    if not (facts.keys() == rows.keys() == proposed.keys() and len(facts) == 11886):
        raise ValueError("coverage")
    buckets = defaultdict(list)
    for item in meta["siblings"]:
        path = item["rfilename"]
        if path.startswith("wake-word-collective/"):
            tag = Path(path).stem.split("-")[-1]
            buckets[tag[-4:]].append((int(tag[:8], 16), sha(path.encode())))
    groups = {}
    for entries in buckets.values():
        last = -1000
        for tick, key in sorted(entries):
            if tick - last > 600:
                members = []
            last = tick
            if key in rows:
                members.append(key)
                groups[key] = members
    exact = set()
    index = defaultdict(list)
    for key, f in facts.items():
        if min(groups[key]) != proposed[key]["group"] or rows[key]["lang"] != f["lang"]:
            raise ValueError("upload group or language")
        if f["problems"] != proposed[key]["quarantine"]:
            raise ValueError("screen")
        for digest in (rows[key]["sha256"] if rows[key]["size"] else None, f.get("pcm_sha256")):
            if digest:
                if digest in exact:
                    raise ValueError("unexpected duplicate")
                exact.add(digest)
        if not f["problems"]:
            for token in f["landmarks"]:
                index[token].append(key)
    pairs = Counter(p for ids in index.values() if 1 < len(ids) <= 24 for p in combinations(ids, 2))
    n = sum(v >= 3 for v in pairs.values())
    if previous != dict(exact_redundant=0, candidates=n, merged=[]):
        raise ValueError("acoustic screen changed")
    return {min(v): v for v in groups.values()}


def freeze(root):
    data = {Path(p).stem: checked(root / p, h) for p, h in PINS.items()}

    def records(key):
        return {
            r["id"]: r for r in map(json.loads, data[key].splitlines()) if r.get("source") != "home"
        }

    facts, rows, proposed = map(records, ("facts", "selected", "proposed"))
    groups = audit(
        json.loads(data["nabu_meta"]),
        facts,
        rows,
        proposed,
        json.loads(data["summary"])["duplicates"],
    )
    parts = assign(groups, facts)
    train = sorted(
        (k for k in groups if parts[k] == "train"), key=lambda k: sha(("verifier/" + k).encode())
    )
    reserved = set(train[: round(15 * len(train) / 100)])
    output = []
    for i, f in sorted(facts.items()):
        group = proposed[i]["group"]
        part = parts[group]
        if f["lang"] in HELD and part != "test":
            raise ValueError("held language")
        if f["lang"] not in ("cs", "sk") and part != proposed[i]["proposal"]:
            raise ValueError("unexpected reassignment")
        output.append(
            dict(
                id=i,
                group=group,
                lang=f["lang"],
                ext=f["ext"],
                source_sha256=rows[i]["sha256"],
                partition=part,
                verifier=group in reserved,
                quarantine=f["problems"],
                pcm_sha256=f.get("pcm_sha256"),
                seconds=f.get("seconds"),
                dbfs=f.get("rms_dbfs"),
            )
        )
    payload = "".join(json.dumps(r, sort_keys=True) + "\n" for r in output).encode()
    file = root / "run/bench/split.jsonl"
    file.parent.mkdir(parents=True, exist_ok=True)
    for path, content in [
        (file, payload),
        (file.with_suffix(".sha256"), (sha(payload) + "  split.jsonl\n").encode()),
    ]:
        if path.exists():
            checked(path, sha(content))
        else:
            with path.open("xb") as stream:
                stream.write(content)
    print(sha(payload), len(groups), len(reserved))
    for part in PARTS:
        for lang in ("all", "cs", "sk"):
            items = [r for r in output if r["partition"] == part and lang in ("all", r["lang"])]
            good = [r for r in items if not r["quarantine"]]
            print(
                part,
                lang,
                len(items),
                len(good),
                len({r["group"] for r in good}),
                round(sum(r["seconds"] for r in good) / 3600, 5),
                Counter(p for r in items for p in r["quarantine"]),
            )


if __name__ == "__main__":
    freeze(Path(sys.argv[1]))

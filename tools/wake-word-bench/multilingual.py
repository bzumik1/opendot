from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
import gc
import json
from pathlib import Path
import sys
import time
import urllib.request

from freeze import checked, sha

META = "9ff59c56a46d8430316e02ba5cd44afa58cc442b"
SITE = f"https://huggingface.co/datasets/rhasspy/okay-nabu/resolve/{META}/"
GROUPS = {
    "german": "de",
    "english": "en",
    "french": "fr",
    "dutch": "nl af lb",
    "slavic": "pl ru uk bg sl hr bs sr mk be",
    "spanish": "es ca gl",
    "nordic": "sv da no is fo",
    "east-asian": "ja zh yue ko vi th ms id fil km",
    "portuguese": "pt",
    "italian": "it ro",
    "middle-east": "he tr ar fa",
    "finno-baltic": "hu fi et lt lv",
    "south-asian": "hi ur ml ne si te bn gu kn pa ta dv",
}
ACCENT = {lang: name for name, langs in GROUPS.items() for lang in langs.split()}
TEST, DEV, PER_SESSION = 120, 40, 8


def sessions(meta, used):
    if meta["sha"] != META:
        raise ValueError("revision")
    tags = defaultdict(list)
    for item in meta["siblings"]:
        name = item["rfilename"]
        if name.startswith("wake-word-collective/"):
            tag = Path(name).stem.split("-")[-1]
            tags[tag[-4:]].append((int(tag[:8], 16), sha(name.encode()), name, item["size"]))
    for entries in tags.values():
        if any(e[1] in used for e in entries):
            continue
        members, last = [], None
        for entry in sorted(entries):
            if members and entry[0] - last > 600:
                yield members
                members = []
            last = entry[0]
            members.append(entry)
        yield members


def divide(found):
    pools = defaultdict(list)
    skipped = Counter()
    for members in found:
        langs = Counter(e[2].split("/")[1] for e in members)
        lang = min(langs, key=lambda k: (-langs[k], k))
        if lang not in ACCENT:
            skipped[lang] += 1
            continue
        key = min(e[1] for e in members)
        pools[ACCENT[lang]].append((sha(("multilingual/" + key).encode()), key, members))
    parts = {"test": [], "dev": [], "train": []}
    for accent, pool in sorted(pools.items()):
        for i, (_, key, members) in enumerate(sorted(pool)):
            part = "test" if i < TEST else "dev" if i < TEST + DEV else "train"
            chosen = sorted(members, key=lambda e: e[1])
            if part != "test":
                chosen = chosen[:PER_SESSION]
            parts[part] += [
                dict(id=k, session=key, accent=accent, lang=name.split("/")[1], path=name, size=n)
                for _, k, name, n in chosen
            ]
    return parts, skipped


def plan(root, out):
    meta = json.loads((root / "dl/nabu_meta.json").read_bytes())
    chosen = map(json.loads, (root / "dl/selected.jsonl").read_text().splitlines())
    parts, skipped = divide(sessions(meta, {r["id"] for r in chosen if r["source"] == "nabu"}))
    seen = {}
    for part, rows in parts.items():
        for row in rows:
            if seen.setdefault(row["session"], part) != part:
                raise ValueError("session in two parts")
        data = "".join(json.dumps(r, sort_keys=True) + "\n" for r in rows).encode()
        path = out / f"multi-human-{part}.jsonl"
        if path.exists() and path.read_bytes() != data:
            raise ValueError("plan changed")
        path.write_bytes(data)
        count = Counter(accent for _, accent in {(r["session"], r["accent"]) for r in rows})
        print(part, len(rows), sum(r["size"] for r in rows) >> 20, "MiB", sha(data), dict(count))
    print("no group", dict(skipped))


def fetch(row, folder):
    path = folder / (row["id"] + Path(row["path"]).suffix)
    if not path.exists():
        for attempt in range(6):
            try:
                with urllib.request.urlopen(SITE + row["path"], timeout=60) as reply:
                    data = reply.read((2 << 20) + 1)
                break
            except OSError as error:
                if attempt == 5:
                    raise
                asked = getattr(error, "headers", None) or {}
                asked = asked.get("Retry-After", "")
                time.sleep(min(int(asked), 600) if asked.isdigit() else 5 * 2**attempt)
        if len(data) != row["size"]:
            raise ValueError("size")
        path.with_suffix(".tmp").write_bytes(data)
        path.with_suffix(".tmp").replace(path)
    return path


def bank(root, out, part, pin):
    if part not in ("dev", "train"):
        raise PermissionError("the test part stays closed")
    from decode import center, decode

    split = map(json.loads, (root / "run/bench/split.jsonl").read_text().splitlines())
    known = {r["pcm_sha256"] for r in split if r.get("pcm_sha256")}
    rows = list(map(json.loads, checked(out / f"multi-human-{part}.jsonl", pin).splitlines()))
    folder = out / "files"
    folder.mkdir(exist_ok=True)
    items, dropped, offset = [], Counter(), 0
    target = out / f"multi-human-{part}.bin"
    with ThreadPoolExecutor(3) as pool, target.with_suffix(".tmp").open("wb") as audio:
        for row, path in zip(rows, pool.map(lambda r: fetch(r, folder), rows), strict=True):
            try:
                pcm, _ = decode(path.read_bytes(), path.suffix)
            except (ValueError, OSError) as error:
                dropped[type(error).__name__] += 1
                continue
            finally:
                gc.collect()
            key = sha(center(pcm).tobytes())
            if len(pcm) < 8000 or key in known:
                dropped["short" if len(pcm) < 8000 else "duplicate"] += 1
                continue
            known.add(key)
            audio.write(pcm.astype("<i2").tobytes())
            items.append(dict(row, length=len(pcm), pcm=key))
            offset += len(pcm)
    target.with_suffix(".tmp").replace(target)
    index = dict(width=2, sha256=sha(target.read_bytes()), items=items)
    target.with_suffix(".json").write_text(json.dumps(index) + "\n")
    print(part, len(items), round(offset / 57600000, 2), "h", dict(dropped), index["sha256"])


if __name__ == "__main__":
    root, out = Path(sys.argv[2]), Path(sys.argv[3])
    if sys.argv[1] == "plan":
        plan(root, out)
    else:
        bank(root, out, *sys.argv[4:])

import json
from pathlib import Path
import sys
import subprocess
from meetings import log

from freeze import checked, sha
import parliament
from soak import stage

TEST = "3ce79536cc937e4b68d7b570768e211db691350a117250c0b20ce297057c9885"


def split(rows, test):
    held = {r["group"] for r in test}
    rest = {k: v for k, v in rows.items() if v["group"] not in held}
    days = sorted({v["group"] for v in rest.values()})
    dev = set(days[: round(len(days) * 0.4)])
    return rest, dev


def reserve(root, index):
    base = root / "run/bench"
    catalog = root / "dl/astra"
    test = list(map(json.loads, checked(base / "vox.jsonl", TEST).splitlines()))
    rows, excluded = parliament.plan(catalog, complete=True)
    wanted, dev = split(rows, test)
    print(len(wanted), len(dev), excluded)
    meta = json.loads(checked(catalog / "vox", parliament.META))
    shards = [r for r in meta["siblings"] if r["rfilename"].startswith("cs/")]
    if index is not None:
        shard = shards[index]
        subprocess.run([root / "bin/guard.sh", str((shard["size"] >> 20) + 640)], check=True)
        log(root, "vox-remainder", str(index))
        url = (
            f"https://huggingface.co/datasets/facebook/voxpopuli/resolve/{parliament.REVISION}/"
            + shard["rfilename"]
        )
        path = base / f"remainder-{index}.jsonl"
        with stage(
            root, f"vox{index}.parquet", url, shard["size"], shard["lfs"]["sha256"]
        ) as folder:
            with (
                path.with_suffix(".tmp").open("w") as out,
                path.with_suffix(".s16").open("wb") as audio,
            ):
                for key, pcm in parliament.read(folder, index, wanted, catalog):
                    row = dict(
                        wanted[key], id=key, shard=index, samples=len(pcm) // 2, pcm=sha(pcm)
                    )
                    if row["group"] in dev:
                        row["offset"] = audio.tell()
                        audio.write(pcm)
                    print(json.dumps(row, sort_keys=True), file=out)
            path.with_suffix(".tmp").replace(path)
        print(index, sha(path.read_bytes()))
        return
    seen = {r["pcm"] for r in test}
    panels = {"vox-dev": [], "vox-cal": []}
    for i in range(len(shards)):
        for line in (base / f"remainder-{i}.jsonl").read_text().splitlines():
            r = json.loads(line)
            original = wanted.pop(r["id"])
            if any(r[k] != v for k, v in original.items()) or r["shard"] != i:
                raise ValueError("wrong excerpt")
            if r["pcm"] in seen or not 0 < r["samples"] <= r["b"] - r["a"] + 1600:
                excluded["pcm"] += 1
                continue
            seen.add(r["pcm"])
            panels["vox-dev" if r["group"] in dev else "vox-cal"].append(r)
    if wanted:
        raise ValueError("incomplete")
    for name, items in panels.items():
        data = "".join(json.dumps(r, sort_keys=True) + "\n" for r in items).encode()
        (base / (name + ".jsonl")).write_bytes(data)
        print(
            name,
            len(items),
            len({r["group"] for r in items}),
            sum(r["samples"] for r in items) / 57600000,
            sha(data),
        )
    print(excluded)


if __name__ == "__main__":
    reserve(Path(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else None)

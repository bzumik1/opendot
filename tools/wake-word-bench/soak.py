from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

import numpy as np

from freeze import checked, sha
import meetings
import parliament
import sdm

ALLOWED = {"cal": ("icsi", "vox-cal"), "test": ("ami", "vox", "sonyc")}
SONYC = "https://zenodo.org/records/5129078/files/SONYC-Backgrounds.tar.gz"


@contextmanager
def stage(root, filename, url, size, digest):
    folder = root / "dl/astra"
    if (folder / filename).exists():
        yield folder
        return
    subprocess.run([root / "bin/guard.sh", str((size >> 20) + 4)], check=True)
    with tempfile.TemporaryDirectory(dir=folder) as temp:
        path = Path(temp) / filename
        subprocess.run(
            [
                "curl",
                "-qfsSL",
                "--proto",
                "=https",
                "--max-time",
                "700",
                "--max-filesize",
                str(size),
                "-o",
                path,
                url,
            ],
            check=True,
        )
        with path.open("rb") as f:
            if (
                path.stat().st_size != size
                or hashlib.file_digest(f, "sha256").hexdigest() != digest
            ):
                raise ValueError("invalid transfer")
        yield path.parent


def segments(part, items, previous):
    if previous:
        for key in list(previous):
            if key in items and items[key]["pcm"] == previous[key]["pcm"]:
                previous.pop(key)
                items.pop(key)
    for i, shard in enumerate(sdm.shards(part.root / "dl/astra")):
        if not any(r["shard"] == i for r in items.values()):
            continue
        part.record(f"ami/shard/{i}")
        url = (
            f"https://huggingface.co/datasets/edinburghcstr/ami/resolve/{sdm.REVISION}/"
            + shard["rfilename"]
        )
        name = f"sdm{i}.parquet"
        with stage(part.root, name, url, shard["size"], shard["lfs"]["sha256"]) as folder:
            for meta, raw in sdm.read(folder / name, i, shard):
                key = meta["id"]
                if key in items:
                    if meta != items.pop(key):
                        raise ValueError("meeting segment changed")
                    yield np.frombuffer(raw, "<i2"), dict(id=key, group=meta["group"], lang="en")
    if items:
        raise ValueError("missing meeting segments")


def external(part, source, digest, previous=None):
    if source not in ALLOWED.get(part.part, ()) and not (source == "sonyc" and part.part == "cal"):
        raise PermissionError("wrong exposure")
    part.record("manifest/" + source)
    rows = list(map(json.loads, checked(part.base / (source + ".jsonl"), digest).splitlines()))
    wanted = {r["id"]: r for r in rows if "pcm" in r}
    if not wanted or len(wanted) != sum("pcm" in r for r in rows):
        raise ValueError("missing or duplicate media")
    if source == "ami":
        items = {key: wanted.pop(key) for key in list(wanted) if "shard" in wanted[key]}
        if items:
            yield from segments(part, items, previous)
    if source in ("ami", "icsi"):
        for key, row in wanted.items():
            ids = [sha(f"{key}/{i}".encode()) for i in range(len(row["segments"]))]
            if previous and ids and all(k in previous for k in ids):
                for k in ids:
                    previous.pop(k)
                continue
            group = sha((source + (key[:6] if source == "ami" else key)).encode())
            part.record(source + "/" + key)
            h, pcm = meetings.fetch(part.root, source, row)
            if h != row["sha256"] or sha(pcm) != row["pcm"]:
                raise ValueError("meeting changed")
            for i, (start, end) in enumerate(row["segments"]):
                yield (
                    np.frombuffer(pcm, "<i2")[start:end],
                    dict(id=sha(f"{key}/{i}".encode()), group=group, lang="en"),
                )
        return
    if source == "sonyc":
        import urban

        wanted = {k: r for k, r in wanted.items() if r["reserved"] == (part.part == "cal")}
        if not wanted:
            raise ValueError("empty noise partition")
        part.record("sonyc/archive")
        with stage(part.root, "sonyc.tar.gz", SONYC, 307235372, urban.ARCHIVE) as folder:
            for meta, pcm in urban.recordings(folder / "sonyc.tar.gz", part.part == "cal"):
                key = meta["id"]
                if key in wanted:
                    if meta != wanted.pop(key):
                        raise ValueError("noise changed")
                    if meta["reserved"] == (part.part == "cal"):
                        yield pcm, dict(id=key, group=meta["group"], lang="noise")
    else:
        if previous:
            for k in list(previous):
                if k in wanted and wanted[k]["pcm"] == previous[k]["pcm"]:
                    previous.pop(k)
                    wanted.pop(k)
        meta = json.loads(checked(part.root / "dl/astra/vox", parliament.META))
        shards = [r for r in meta["siblings"] if r["rfilename"].startswith("cs/")]
        for i, shard in enumerate(shards):
            if not any(r["shard"] == i for r in wanted.values()):
                continue
            part.record(f"vox/shard/{i}")
            url = (
                f"https://huggingface.co/datasets/facebook/voxpopuli/resolve/{parliament.REVISION}/"
                + shard["rfilename"]
            )
            with stage(
                part.root, f"vox{i}.parquet", url, shard["size"], shard["lfs"]["sha256"]
            ) as folder:
                for key, pcm in parliament.read(folder, i, wanted, part.root / "dl/astra"):
                    row = wanted.pop(key)
                    if row["shard"] != i or sha(pcm) != row["pcm"]:
                        raise ValueError("segment changed")
                    yield np.frombuffer(pcm, "<i2"), dict(id=key, group=row["group"], lang="cs")
    if wanted:
        raise ValueError("incomplete replay")


class UrbanBackground:
    def __init__(self, part, digest):
        self.items = [pcm for pcm, _ in external(part, "sonyc", digest)]
        if not self.items:
            raise ValueError("no noise")

    def draw(self, rng, n):
        i = int(rng.integers(len(self.items)))
        source = self.items[i]
        start = int(rng.integers(max(1, len(source) - n + 1)))
        return np.resize(source[start:], n).astype(float), [i, start]


def overlap_inventory(rows):
    ordered = sorted(rows, key=lambda r: sha(("overlap/" + r["id"]).encode()))
    longest = max(ordered, key=lambda r: r["samples"])
    return [longest] + [r for r in ordered if r != longest][:255]


class SpeechBackground:
    def __init__(self, part, digest, directory):
        self.part = part
        if part.part != "test":
            raise PermissionError("test overlap only")
        self.directory = directory / "overlap"
        self.directory.mkdir(exist_ok=True)
        self.source = "vox"
        data = checked(part.base / (self.source + ".jsonl"), digest)
        self.rows = overlap_inventory(map(json.loads, data.splitlines()))
        self.selected = {r["id"]: r for r in self.rows}

    def store(self, key, pcm):
        if key in self.selected:
            if sha(pcm) != self.selected[key]["pcm"]:
                raise ValueError("background mismatch")
            path = self.directory / key
            path.with_suffix(".tmp").write_bytes(pcm)
            path.with_suffix(".tmp").replace(path)

    def draw(self, rng, n):
        row = rng.choice([r for r in self.rows if r["samples"] >= n])
        key = row["id"]
        self.part.record("overlap/" + key)
        pcm = np.frombuffer(checked(self.directory / key, row["pcm"]), "<i2")
        start = int(rng.integers(len(pcm) - n + 1))
        return pcm[start : start + n].astype(float), [key, start]

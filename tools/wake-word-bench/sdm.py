from collections import defaultdict
import hashlib
import json
from pathlib import Path
import struct
import sys

from freeze import checked, sha
from labels import corroborated
from meetings import log
from parliament import decode

REVISION = "46f28f2503e2ec48f8867a84eef356c70476beab"
META = "5d253385e70fe4f0111c7902b0d323139df42eaf17fb57170c2fa61d20e6de3a"


def shards(folder):
    meta = json.loads(checked(folder / "sdm", META))
    if meta["sha"] != REVISION:
        raise ValueError("wrong release")
    return [r for r in meta["siblings"] if r["rfilename"].startswith("sdm/")]


def merge(items):
    start = end = 0
    buf = bytearray()
    for a, raw in sorted(items, key=lambda x: x[0]):
        if a > end and buf:
            yield start, end, bytes(buf)
            buf.clear()
        if not buf:
            start = end = a
        n = len(raw) // 2
        overlap = min(n, end - a)
        if buf[2 * (a - start) : 2 * (a - start + overlap)] != raw[: 2 * overlap]:
            raise ValueError("inconsistent channel or timestamps")
        buf.extend(raw[2 * overlap :])
        end += n - overlap
    if buf:
        yield start, end, bytes(buf)


def read(path, i, shard):
    import pyarrow.parquet as pq

    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != shard["lfs"]["sha256"]:
            raise ValueError("shard mismatch")
    table = pq.ParquetFile(path)
    cols = ["meeting_id", "begin_time", "end_time", "audio", "text"]
    groups = defaultdict(list)
    rejected = defaultdict(int)
    for batch in table.iter_batches(columns=cols, batch_size=32, use_threads=False):
        for row in batch.to_pylist():
            if not row["text"] or corroborated(row["text"]):
                rejected["transcript"] += 1
                continue
            a, b = [int(round(row[k], 2) * 16000) for k in ("begin_time", "end_time")]
            data = row["audio"]["bytes"]
            if not data or len(data) > 4000000 or b <= a:
                rejected["size"] += 1
                continue
            if struct.unpack_from("<HHI", data, 20) != (3, 1, 16000):
                rejected["format"] += 1
                continue
            pcm = decode(data)
            if a < 0 or len(pcm) != (b - a) * 2:
                rejected["duration"] += 1
                continue
            groups[row["meeting_id"]].append((a, pcm))
    if rejected:
        print("excluded", i, dict(rejected), flush=True)
    for key in sorted(groups):
        for a, b, raw in merge(groups[key]):
            yield dict(
                id=sha(f"{key}/{a}/{b}".encode()),
                meeting=key,
                group=sha(("ami" + key[:6]).encode()),
                shard=i,
                a=a,
                b=b,
                samples=b - a,
                pcm=sha(raw),
            ), raw


def inventory(root, i):
    folder, base = root / "dl/astra", root / "run/bench"
    log(root, "sdm", str(i))
    path = base / f"sdm{i}.jsonl"
    n = 0
    with path.with_suffix(".tmp").open("w") as out:
        for meta, raw in read(folder / f"sdm{i}.parquet", i, shards(folder)[i]):
            print(json.dumps(meta, sort_keys=True), file=out)
            n += meta["samples"]
    path.with_suffix(".tmp").replace(path)
    print(i, n / 57600000, flush=True)


if __name__ == "__main__":
    inventory(Path(sys.argv[1]), int(sys.argv[2]))

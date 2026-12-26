from collections import Counter, defaultdict
import csv
import gzip
import hashlib
import io
import json
from pathlib import Path
import sys

from freeze import checked, sha
from labels import corroborated
from meetings import log

REVISION = "42f01879c780b4a2e90ec0b4f616c2ece526e4f1"
TIMES = "5491ec7759fd9eac629647b09a4d023ef11d2b3400984cd5024eb1b2d4749fc7"
META = "e477f920e84f2e129d86659addab8398b508dd1d5c210558d95a84e73fa3a23b"


def plan(folder, complete=False):
    data = gzip.decompress(checked(folder / "vox-times.gz", TIMES)).decode()
    rows = csv.DictReader(io.StringIO(data), delimiter="|", quoting=csv.QUOTE_NONE)
    sessions = defaultdict(list)
    excluded = Counter()
    for r in rows:
        if r["split"] not in ("train", "dev", "test"):
            continue
        if not r["normed_text"].strip() or corroborated(r["normed_text"]):
            excluded["transcript"] += 1
            continue
        a, b = [round(float(r[k]) * 16000) for k in ("start_time", "end_time")]
        sessions[r["session_id"]].append((a, b, r["id_"]))
    result = {}
    total = 0
    for session in sorted(sessions, key=lambda x: sha(x.encode())):
        end = -1
        for a, b, name in sorted(sessions[session]):
            if a < end or b <= a:
                excluded["overlap"] += 1
                continue
            end = b
            key = sha((session + "-" + name).encode())
            result[key] = dict(
                group=sha(session[:8].encode()), session=sha(session.encode()), a=a, b=b
            )
            total += b - a
        if not complete and total >= 36 * 57600000:
            break
    return result, excluded


def decode(data):
    import av

    if not data or len(data) > 4000000:
        raise ValueError("invalid speech segment")
    fmt = {b"fLaC": "flac", b"RIFF": "wav", b"OggS": "ogg"}[data[:4]]
    with av.open(io.BytesIO(data), format=fmt, options={"protocol_whitelist": ""}) as f:
        (stream,) = f.streams.audio
        stream.codec_context.thread_count = 1
        if stream.codec_context.rate != 16000 or stream.codec_context.channels != 1:
            raise ValueError("wrong format")
        resample = av.AudioResampler(format="s16", layout="mono", rate=16000)
        pcm = bytearray()
        for frame in f.decode(stream):
            for block in resample.resample(frame):
                pcm.extend(block.to_ndarray().astype("<i2").tobytes())
                if len(pcm) > 120 * 32000:
                    raise ValueError("too long")
        for block in resample.resample(None):
            pcm.extend(block.to_ndarray().astype("<i2").tobytes())
        return bytes(pcm)


def read(folder, i, wanted, catalog=None):
    import pyarrow.parquet as pq

    meta = json.loads(checked((catalog or folder) / "vox", META))
    shards = [r for r in meta["siblings"] if r["rfilename"].startswith("cs/")]
    path = folder / f"vox{i}.parquet"
    with path.open("rb") as f:
        if (
            meta["sha"] != REVISION
            or hashlib.file_digest(f, "sha256").hexdigest() != shards[i]["lfs"]["sha256"]
        ):
            raise ValueError("shard mismatch")
    file = pq.ParquetFile(path)
    for batch in file.iter_batches(batch_size=16, columns=["audio_id", "audio"], use_threads=False):
        for j, name in enumerate(batch.column(0)):
            key = sha(name.as_py().encode())
            if key in wanted:
                data = batch.column(1)[j].as_py()["bytes"]
                yield key, decode(data) if data and len(data) <= 4000000 else b""


def inventory(root, i):
    folder, base = root / "dl/astra", root / "run/bench"
    log(root, "vox", str(i))
    wanted, excluded = plan(folder)
    path = base / f"vox{i}.jsonl"
    rows = []
    for key, pcm in read(folder, i, wanted):
        rows.append(dict(wanted[key], id=key, shard=i, samples=len(pcm) // 2, pcm=sha(pcm)))
    with path.with_suffix(".tmp").open("w") as out:
        for row in rows:
            print(json.dumps(row, sort_keys=True), file=out)
    path.with_suffix(".tmp").replace(path)
    print(
        i, len(rows), sum(r["samples"] for r in rows) / 57600000, len(wanted), excluded, flush=True
    )


def combine(root):
    base = root / "run/bench"
    wanted, excluded = plan(root / "dl/astra")
    rows = {}
    for i in range(6):
        for line in (base / f"vox{i}.jsonl").read_text().splitlines():
            r = json.loads(line)
            if r["id"] in rows:
                raise ValueError("duplicate id")
            rows[r["id"]] = r
    if rows.keys() != wanted.keys():
        raise ValueError("incomplete")
    seen = set()
    total = 0
    keep = []
    for key in wanted:
        row = rows[key]
        if total >= 30 * 57600000 and row["session"] != keep[-1]["session"]:
            break
        if row["pcm"] in seen or row["samples"] <= 0 or row["samples"] > row["b"] - row["a"] + 1600:
            excluded["pcm"] += 1
            continue
        seen.add(row["pcm"])
        keep.append(row)
        total += row["samples"]
    payload = "".join(json.dumps(r, sort_keys=True) + "\n" for r in keep).encode()
    (base / "vox.jsonl").write_bytes(payload)
    print(len(keep), total / 57600000, len({r["group"] for r in keep}), excluded, sha(payload))


if __name__ == "__main__":
    if len(sys.argv) == 3:
        inventory(Path(sys.argv[1]), int(sys.argv[2]))
    else:
        combine(Path(sys.argv[1]))

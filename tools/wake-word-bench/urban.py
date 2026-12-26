from collections import Counter
import hashlib
import io
import json
from pathlib import Path
import sys
import tarfile

import av
import numpy as np

from freeze import sha
from meetings import log

ARCHIVE = "cafd6ef96834d98d3381522253f0c22c4d5cbca1b02c81dc13b8cf37fdcfcb0a"


def recordings(path, reserved=None):
    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != ARCHIVE:
            raise ValueError("archive mismatch")
    with tarfile.open(path, "r|gz") as archive:
        for member in archive:
            if not member.isfile() or not member.name.endswith(".wav"):
                continue
            if reserved is not None and (Path(member.name).parts[-2] == "valid") != reserved:
                continue
            if not 44 <= member.size <= 2000000:
                raise ValueError("bad member")
            content = archive.extractfile(member).read()
            with av.open(
                io.BytesIO(content), format="wav", options={"protocol_whitelist": ""}
            ) as f:
                (stream,) = f.streams.audio
                stream.codec_context.thread_count = 1
                convert = av.AudioResampler(format="s16", layout="mono", rate=16000)
                frames = [
                    b.to_ndarray().ravel() for a in f.decode(stream) for b in convert.resample(a)
                ]
                frames.extend(b.to_ndarray().ravel() for b in convert.resample(None))
                pcm = np.concatenate(frames).astype("<i2")
                if abs(len(pcm) - 160000) > 160:
                    raise ValueError("unexpected noise duration")
                group = Path(member.name).name.split("_")[0]
                yield (
                    dict(
                        id=sha(member.name.encode()),
                        group=sha(group.encode()),
                        pcm=sha(pcm.tobytes()),
                        samples=len(pcm),
                        reserved=Path(member.name).parts[-2] == "valid",
                    ),
                    pcm,
                )


def inventory(root):
    log(root, "sonyc", "archive")
    seen = set()
    counts = Counter()
    path = root / "run/bench/sonyc.jsonl"
    with path.with_suffix(".tmp").open("w") as out:
        for meta, pcm in recordings(root / "dl/astra/sonyc.tar.gz"):
            if meta["pcm"] in seen or not np.any(pcm):
                counts["excluded"] += 1
                continue
            seen.add(meta["pcm"])
            counts["samples"] += len(pcm)
            print(json.dumps(meta, sort_keys=True), file=out)
    path.with_suffix(".tmp").replace(path)
    print(len(seen), counts, counts["samples"] / 57600000, sha(path.read_bytes()))


if __name__ == "__main__":
    inventory(Path(sys.argv[1]))

from contextlib import ExitStack
import json
from pathlib import Path
import sys

import numpy as np

from corpus import Partition
from runtime import Process
from score import models


def smoke(root, binary, config):
    seeds = root / "run/seedmodels"
    cfg = json.loads(config.read_bytes())["models"]
    for name in ("T", "T-L"):
        cfg[name] = dict(
            kind="trigger",
            model=str(seeds / (name + ".tflite")),
            cutoff=254,
            sha256=json.loads((seeds / (name + ".json")).read_bytes())["sha256"],
        )
    cfg["TV"] = dict(
        cfg["T"],
        kind="cascade",
        cutoff=0,
        v=0,
        verifier=str(seeds / "V.tflite"),
        verifier_sha256=json.loads((seeds / "V.json").read_bytes())["sha256"],
    )
    part = Partition(root, "dev", "smoke")
    rows = [r for r in part.rows.values() if not r["quarantine"]]
    with ExitStack() as stack:
        detectors = models(stack, binary, cfg)
        frontend = Process([binary, "features"])
        stack.callback(frontend.close)
        for ext in (".webm", ".mp4", ".ogg"):
            row = next(r for r in rows if r["ext"] == ext)
            raw = part.read(row["id"])
            features = frontend.features(raw)
            np.testing.assert_equal(features.shape, (len(raw) // 160 - 2, 40))
            answers = {n: d.score(raw) for n, d in detectors.items()}
            for n, d in detectors.items():
                if d.score(raw) != answers[n]:
                    raise ValueError("state crossed clips")
            print(ext, len(raw), {n: len(r["events"]) for n, r in answers.items()})


if __name__ == "__main__":
    smoke(*map(Path, sys.argv[1:]))

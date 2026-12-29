# SPDX-License-Identifier: MIT OR Apache-2.0
from contextlib import ExitStack
from functools import lru_cache
import json
import sys
import time

import breath
from corpus import Partition
from development import ADDED, development
from freeze import checked, sha
from inputs import BASE, BIN, HERE, OUT, PREP, ROOT, digest, write
import numpy as np
from runtime import Process, Graph, Trigger

ORIGINAL = BASE / "261de0e0c9e79054e70a6ce5b18378730ecb6d6ad916a81bb8da10ca46c21c2a"


def config():
    return json.loads(
        checked(
            BASE / "dev-soak.json",
            "eca07cafcee5ce26ecad1e6bbdb687a6182d1ebe09bc4216f9d1abdee9ce5f47",
        )
    )


SPEECH = ("speech", "speech-test", "speech-train", "vox-dev")
NOISE = ("noise", "noise-test")
PANELS = (
    "raw",
    "moderate",
    "timed",
    "similar",
    *SPEECH,
    *NOISE,
    "severe",
    "overlap",
    "room",
    "breath",
)
SWEEP = OUT / "sweep"


def rows(panel):
    if panel not in PANELS:
        raise ValueError("development only")
    data = checked(
        ORIGINAL / (panel + ".jsonl"), (ORIGINAL / (panel + ".sha256")).read_text().strip()
    )
    return list(map(json.loads, data.splitlines()))


def audio(panel):
    from score import trials

    part = Partition(ROOT, "dev", "stage4")
    if panel == "breath":
        it = breath.trials(part, config(), ORIGINAL)
    elif panel in ADDED:
        it = development(part, config(), panel)
    else:
        it = trials(part, PREP, panel)
    for row, (pcm, meta) in zip(rows(panel), it, strict=True):
        if row["id"] != meta["id"] or row["pcm"] != sha(pcm.tobytes()):
            raise ValueError("development drift")
        yield row, pcm


def command(stack, *args):
    proc = Process(list(args))
    stack.callback(proc.close)
    return proc


def signature(model):
    return sha(
        "".join(
            digest(x) for x in (BIN, model, SWEEP, HERE / "replay.py", ORIGINAL / "run.json")
        ).encode()
    )


def parity(key, index, workers):
    start = time.monotonic()
    model = OUT / "exports" / key / "model.tflite"
    pin = digest(model)
    directory = OUT / "parity" / key
    directory.mkdir(exist_ok=True, parents=True)
    path = directory / f"{index}-{workers}.json"
    tag = signature(model)
    state = json.loads(path.read_bytes()) if path.exists() else {"tag": tag, "results": {}}
    if tag != state["tag"]:
        raise ValueError("parity inputs changed")
    vm = Graph(model, pin)

    @lru_cache(maxsize=8192)
    def predict(x):
        return vm(np.frombuffer(x, np.int8))

    with ExitStack() as stack:
        front = command(stack, BIN, "features")
        trace = command(stack, SWEEP, model, "trace")
        pairs = []
        for c, p in ((179, None), (179, 90)):
            rust = command(stack, BIN, "stream", model, pin, str(c), *([str(p)] if p else []))
            oracle = Trigger(front, lambda x: predict(x.tobytes()), c, paired=p)
            pairs.append((rust, oracle))
        for panel in ("raw", "breath"):
            for i, (r, pcm) in enumerate(audio(panel)):
                if (i if panel == "raw" else i // 72) % workers != index or r["id"] in state[
                    "results"
                ]:
                    continue
                count = 0
                if i % 127 == 0:
                    actual = trace.score(pcm)
                    features = np.pad(front.features(pcm), ((189, 0), (0, 0)), constant_values=-128)
                    ref = [
                        predict(features[j : j + 193].tobytes())
                        for j in range(0, len(features) - 192, 4)
                    ]
                    if ref != actual:
                        raise ValueError(("full/stream reference mismatch", key, panel, i))
                    count = len(ref)
                answers = []
                for rust, oracle in pairs:
                    got, expected = rust.score(pcm), oracle.score(pcm)
                    if got != expected:
                        raise ValueError(("parity", key, panel, r["id"], got, expected))
                    answers.append(len(got["events"]))
                state["results"][r["id"]] = [panel, *answers, count]
                elapsed = time.monotonic() - start
                if len(state["results"]) % 100 == 0 or elapsed > 1050:
                    write(path, state)
                    print(
                        key,
                        index,
                        panel,
                        len(state["results"]),
                        round(elapsed, 2),
                        predict.cache_info(),
                    )
                    if elapsed > 1050:
                        return
    state["complete"] = True
    write(path, state)


def verify(keys, workers):
    totals = {}
    for key in keys:
        model = OUT / "exports" / key / "model.tflite"
        tag = signature(model)
        records = {}
        for i in range(workers):
            state = json.loads((OUT / "parity" / key / f"{i}-{workers}.json").read_bytes())
            if (
                not state["complete"]
                or state["tag"] != tag
                or records.keys() & state["results"].keys()
            ):
                raise ValueError("incomplete or overlapping parity")
            records.update(state["results"])
        totals[key] = {"model": digest(model), "tag": tag}
        for panel in ("raw", "breath"):
            values = [records.pop(r["id"]) for r in rows(panel)]
            if any(row[0] != panel for row in values):
                raise ValueError("panel mismatch")
            totals[key][panel] = {
                "trials": len(values),
                "sums": np.sum([r[1:] for r in values], axis=0).tolist(),
            }
        if records:
            raise ValueError("unknown trial")
    print(totals)
    write(OUT / "parity.json", totals)


if __name__ == "__main__":
    parity(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]))

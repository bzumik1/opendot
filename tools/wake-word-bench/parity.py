from contextlib import ExitStack
from functools import lru_cache
import json
from pathlib import Path
import sys
import time

import numpy as np

import breath
from corpus import Partition
from freeze import sha
from runtime import Graph, Process, Trigger


def compare(root, binary, config, original, graph, worker, workers):
    from score import digest, trials

    part = Partition(root, "dev", "parity")
    cfg = json.loads(config.read_bytes())
    seeds = root / "run/seedmodels"
    model = seeds / (graph + ".tflite")
    pin = json.loads(model.with_suffix(".json").read_bytes())["sha256"]
    vm = Graph(model, pin)
    mid, high = (100, 120) if graph == "T" else (120, 140)
    settings = [(0, None), (mid, None), (high, None), (mid, 0), (high, mid), (254, high)]
    identity = [graph, pin, digest(binary), digest(config), original.name, settings, workers]
    identity.extend(digest(Path(__file__).with_name(k + ".py")) for k in ("runtime", "parity"))
    key = sha(json.dumps(identity).encode())
    target = part.base / f"parity-{graph}-{worker}-{key}.json"
    results = json.loads(target.read_bytes()) if target.exists() else {}
    start = time.monotonic()

    @lru_cache(maxsize=4096)
    def predict(data):
        return vm(np.frombuffer(data, np.int8))

    with ExitStack() as stack:
        frontend = Process([binary, "features"])
        stack.callback(frontend.close)
        pairs = []
        for c, p in settings:
            cmd = [binary, "stream", model, pin, str(c)]
            rust = Process(cmd if p is None else cmd + [str(p)])
            stack.callback(rust.close)
            ref = Trigger(frontend, lambda x: predict(x.tobytes()), c, paired=p)
            pairs.append((rust, ref))
        for panel in ("raw", "breath"):
            rows = list(map(json.loads, (original / (panel + ".jsonl")).read_text().splitlines()))
            actual = trials(part, Path(cfg["prepared"]), panel) if panel == "raw" else breath.trials(part, cfg, original)
            ids = []
            for i, (row, (pcm, meta)) in enumerate(zip(rows, actual, strict=True)):
                if (i if panel == "raw" else i // 72) % workers != worker:
                    continue
                uid = row["id"]
                if meta["id"] != uid or sha(pcm.tobytes()) != row["pcm"]:
                    raise ValueError("input drift")
                ids.append(uid)
                if uid in results:
                    continue
                answers = []
                for j, (rust, ref) in enumerate(pairs):
                    got, expected = rust.score(pcm), ref.score(pcm)
                    if got != expected:
                        raise ValueError((graph, panel, uid, settings[j], got, expected))
                    answers.append(len(got["events"]))
                results[uid] = answers
                if len(results) % 40 == 0 or time.monotonic() - start > 1090:
                    target.with_suffix(".tmp").write_text(json.dumps(results, sort_keys=True))
                    target.with_suffix(".tmp").replace(target)
                    print(panel, worker, len(results), round(time.monotonic()-start, 1), predict.cache_info(), flush=True)
                    if time.monotonic() - start > 1090:
                        return
            print(graph, panel, worker, len(ids), settings, np.sum([results[k] for k in ids], axis=0).tolist(), flush=True)
            target.with_suffix(".tmp").write_text(json.dumps(results, sort_keys=True))
            target.with_suffix(".tmp").replace(target)
    print("complete", target, digest(target))


if __name__ == "__main__":
    compare(*map(Path, sys.argv[1:5]), sys.argv[5], *map(int, sys.argv[6:]))

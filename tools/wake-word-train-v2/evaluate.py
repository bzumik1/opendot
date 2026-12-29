# SPDX-License-Identifier: MIT OR Apache-2.0
from concurrent.futures import ProcessPoolExecutor
import json
import multiprocessing as mp
import os
import sys
import time

from inputs import OUT
from measure import run
from replay import parity, verify


def compare(job):
    key, index, workers = job
    parity(key, index, workers)


def sweep(key):
    run(key, "sweep")


def main():
    keys = list(json.loads((OUT / "trained.json").read_bytes()))
    if not (OUT / "parity.json").exists():
        workers = 4
        jobs = []
        for key in keys:
            for i in range(workers):
                path = OUT / "parity" / key / f"{i}-{workers}.json"
                if not path.exists() or not json.loads(path.read_bytes()).get("complete"):
                    jobs.append((key, i, workers))
        if jobs:
            os.environ["TF_NUM_INTRAOP_THREADS"] = "1"
            with ProcessPoolExecutor(4, mp_context=mp.get_context("fork")) as pool:
                list(pool.map(compare, jobs[:4]))
            return
        verify(keys, workers)
    start = time.monotonic()
    jobs = [key for key in keys if not (OUT / "sweep" / key / "complete").exists()]
    if jobs:
        with ProcessPoolExecutor(4, mp_context=mp.get_context("fork")) as pool:
            list(pool.map(sweep, jobs))
        return
    for key in keys:
        if not (OUT / "float" / key / "complete").exists():
            run(key, "float", start=start)
            if time.monotonic() - start > 880:
                return
    from rank import rank

    rank(keys)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        selection = json.loads((OUT / "sweep-selection.json").read_bytes())
        if selection["winner"]:
            r = selection["candidates"][selection["winner"]]
            run(r["model"], "paired", r["cutoff"])
            if (OUT / "paired" / r["model"] / "complete").exists():
                from rank import rank

                rank([r["model"]], r["cutoff"])
    else:
        main()

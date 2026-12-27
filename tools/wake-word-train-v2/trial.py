# SPDX-License-Identifier: MIT OR Apache-2.0
from contextlib import ExitStack
import subprocess
import time

from fit import smoke
from inputs import BIN, HERE, OUT, Source, digest, inventory
from replay import command, SWEEP
from runtime import Graph
import numpy as np
from render import main as render


def probe():
    pcm = Source("speech-train", inventory()[0])
    x = pcm[pcm.ids[0]][:96000]
    with ExitStack() as stack:
        front = command(stack, BIN, "features")
        values = np.pad(front.features(x), ((189, 0), (0, 0)), constant_values=-128)
        for name in ("T", "T-L"):
            path = OUT / "straight" / name / "export/model.tflite"
            graph = Graph(path, digest(path))
            expected = [graph(values[i : i + 193]) for i in range(0, len(values) - 192, 4)]
            actual = command(stack, SWEEP, path, "trace").score(x)
            if actual != expected:
                raise ValueError("smoke reference mismatch")
            for c, p in ((0, None), (128, None), (179, 64)):
                extra = [str(c)] if p is not None else []
                results = command(stack, SWEEP, path, "events", *extra).score(x)
                stream = command(
                    stack,
                    BIN,
                    "stream",
                    path,
                    digest(path),
                    str(c),
                    *([str(p)] if p is not None else []),
                )
                got = stream.score(x)
                if results[c if p is None else p - 64] != [
                    got["disabled"],
                    len(got["events"]),
                    *got["events"],
                ]:
                    raise ValueError("smoke sweep mismatch")
            print("probe", name, len(actual))


def trial(start):
    subprocess.run(["sh", HERE / "build.sh"], check=True)
    if not (OUT / "plan.json").exists():
        render(start)
    if (OUT / "plan.json").exists() and time.monotonic() - start < 600:
        smoke(start)
        if (OUT / "split/T-L/done-500").exists():
            probe()


if __name__ == "__main__":
    trial(time.monotonic())

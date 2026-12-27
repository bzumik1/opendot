# SPDX-License-Identifier: MIT OR Apache-2.0
from contextlib import ExitStack
import json
import sys
import time

from fit import load
from inputs import BIN, HERE, OUT, digest
from mine import predictor
import numpy as np
from replay import PANELS, SPEECH, SWEEP, audio, command, signature


def floating(pcm, front, predict):
    totals = [[0, 0] for _ in range(127)]
    pending = {0: list(range(128, 255))}
    while pending:
        start = min(pending)
        cuts = pending.pop(start)
        for c in cuts:
            totals[c - 128][0] += min(16320, len(pcm) - start)
        if len(pcm) - start < 16960:
            continue
        x = np.pad(front.features(pcm[start:]), ((97, 0), (0, 0)), constant_values=-128)
        scores = np.clip(np.rint(predict(x[None, :, None, :]).numpy() * 256), 0, 255).astype(
            np.int32
        )
        sums = scores[:-2] + scores[1:-1] + scores[2:]
        high = np.maximum.accumulate(sums)
        for c, hop in zip(
            cuts, np.searchsorted(high, 3 * np.asarray(cuts), side="right"), strict=True
        ):
            if hop == len(high):
                break
            edge = start + (106 + 4 * int(hop)) * 160
            pending.setdefault(edge, []).append(c)
            totals[c - 128][1] += 1
            totals[c - 128].append([edge, int(sums[hop] // 3)])
    return totals


def encode(answers, row, timed):
    values = np.zeros((len(answers), 3), dtype=np.int32)
    if not timed:
        values[:, :2] = np.asarray([a[:2] for a in answers])
        return values
    left, right = (row["start"] + row["end"]) // 2, row["end"] + 16000
    for j, (disabled, n, *events) in enumerate(answers):
        if len(events) != n:
            raise ValueError("truncated events")
        edge = next((t for t, _ in events if left < t <= right), None)
        latency = 2**30 if edge is None else edge - row["end"]
        values[j] = disabled, n, latency
    return values


def store(path, values, tag):
    tmp = path.with_suffix(".pending")
    with tmp.open("wb") as file:
        np.savez_compressed(file, values=values, tag=tag)
    tmp.replace(path)


def run(key, mode, standalone=None, start=None):
    start = start or time.monotonic()
    model = OUT / "exports" / key / "model.tflite"
    tag = signature(model)
    if json.loads((OUT / "parity.json").read_bytes())[key]["tag"] != tag:
        raise ValueError("needs parity")
    directory = OUT / mode / key
    directory.mkdir(exist_ok=True, parents=True)
    tag += digest(HERE / "measure.py") + str(standalone)
    if (mode == "paired") != (standalone is not None):
        raise ValueError("missing standalone")
    panels = PANELS if mode == "sweep" else ("raw", "moderate", "timed", *SPEECH)
    with ExitStack() as stack:
        if mode == "float":
            front = command(stack, BIN, "features")
            path = model.parent.parent / (key + ".float.npz")
            predict = predictor(key.rsplit("-", 1)[0], load(path))
            tag += digest(path)
        else:
            args = [str(standalone)] if standalone else []
            plain = command(stack, SWEEP, model, "counts", *args)
            detail = command(stack, SWEEP, model, "events", *args)
            native = command(
                stack,
                BIN,
                "stream",
                model,
                digest(model),
                *([str(standalone), "64"] if standalone else ["179"]),
            )
        for panel in panels:
            path = directory / (panel + ".npz")
            if path.exists():
                with np.load(path) as old:
                    if old["tag"].item() != tag:
                        raise ValueError("sweep drift")
                continue
            journal = path.with_suffix(".part")
            values = []
            if journal.exists():
                with np.load(journal) as old:
                    if old["tag"].item() != tag:
                        raise ValueError("input drift")
                    values.extend(old["values"])
            timed = panel in ("timed", "room")
            for i, (row, pcm) in enumerate(audio(panel)):
                if i < len(values):
                    continue
                if mode == "float":
                    answers = floating(pcm, front, predict)
                else:
                    check = i % 113 == 0
                    answers = (detail if timed or check else plain).score(pcm)
                    if check:
                        expected = native.score(pcm)
                        if answers[0 if standalone else 179] != [
                            expected["disabled"],
                            len(expected["events"]),
                            *expected["events"],
                        ]:
                            raise ValueError(("sweep disagrees", key, panel, i))
                values.append(encode(answers, row, timed))
                if time.monotonic() - start > 1040:
                    store(journal, np.stack(values), tag)
                    print("paused", key, mode, panel, len(values))
                    return
            store(path, np.stack(values), tag)
            journal.unlink(missing_ok=True)
            print("done", key, mode, panel, len(values), round(time.monotonic() - start, 1))
    (directory / "complete").write_text(tag)


if __name__ == "__main__":
    run(sys.argv[1], sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else None)

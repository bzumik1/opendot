from collections import Counter
from contextlib import ExitStack
import json
import time

from inputs import BIN, OUT, PILOT, digest, write
from replay import NOISE, audio, command
from schedule import estimate, launch

CELLS = ("old-warm", "new-warm", "old-mixed", "new-mixed")


def tally(counter, result, row, samples, timed):
    previous = 0
    matched = False
    for edge, _ in result["events"]:
        delta = edge - previous
        if delta < 16960 or (delta - 16960) % 640:
            raise ValueError("invalid reset grid")
        counter.update(events=1, first=delta == 16960, padded=delta <= 32320, repeat=previous > 0)
        if timed and (row["start"] + row["end"]) // 2 < edge <= row["end"] + 16000:
            matched = True
        previous = edge
    counter.update(items=1, armed=samples - result["disabled"], miss=timed and not matched)


def score(cutoff, models):
    with ExitStack() as stack:
        processes = {
            key: command(stack, BIN, "stream", path, digest(path), str(cutoff))
            for key, path in models.items()
        }
        for panel in (*NOISE, "vox-dev", "timed"):
            path = OUT / f"ablation-{cutoff}-{panel}.json"
            pins = {k: digest(v) for k, v in models.items()}
            if path.exists():
                if json.loads(path.read_bytes())["models"] != pins:
                    raise ValueError("diagnostic export changed")
                continue
            counts = {key: Counter() for key in models}
            for row, pcm in audio(panel):
                for proc in processes.values():
                    proc.send(pcm)
                for key, proc in processes.items():
                    tally(
                        counts[key],
                        json.loads(proc.child.stdout.readline()),
                        row,
                        len(pcm),
                        panel == "timed",
                    )
            write(path, {"models": pins, "counts": counts})
            print(cutoff, panel, counts)


def main():
    if not PILOT:
        raise ValueError("use pilot inputs")
    start = time.monotonic()
    print("smoke", estimate())
    models = {}
    for key in CELLS:
        directory = OUT / key / "T"
        if not (directory / "done-3000").exists():
            launch("fit.py", "T", key, 3000, 3000, start)
            if not (directory / "done-3000").exists():
                return
        models[key] = directory / "export/model.tflite"
    for cutoff in (128, 254):
        score(cutoff, models)
    print("diagnostics complete", round(time.monotonic() - start, 1))


if __name__ == "__main__":
    main()

# SPDX-License-Identifier: MIT OR Apache-2.0
from importlib.metadata import version
import json
import subprocess
import sys
import time

from freeze import sha
from inputs import BASE, BIN, HERE, OUT, SEED, PILOT, open_banks, digest, write
from mine import stages
from replay import config, ORIGINAL, SWEEP
from score import implementation, versions


def fingerprint(files):
    return sha(json.dumps(files, sort_keys=True).encode())


def pins():
    open_banks()
    run = json.loads((ORIGINAL / "run.json").read_bytes())
    sys.path.insert(0, config()["trainer"])
    if (
        digest(ORIGINAL / "run.json") != ORIGINAL.name
        or run["binary"] != digest(BIN)
        or implementation(True) != run["implementation"]
        or versions() != run["versions"]
    ):
        raise ValueError("bench drift")
    sys.path.pop(0)
    code = {p.name: digest(p) for p in HERE.iterdir() if p.suffix in (".py", ".sh", ".rs")}
    data = {
        name: digest(OUT / name)
        for name in (
            "banks.json",
            "labels.json",
            "evidence.json",
            "retention.json",
            "render.json",
            "plan.json",
            "readers.json",
            "quarantine.json",
            "playback.npy",
        )
    }
    data.update(
        {
            name: digest(BASE / name)
            for name in (
                "review-fixes.sha256",
                "split.jsonl",
                "speech-train-dev.json",
                "exposure.json",
                "rights-soak.json",
                "dev-soak.json",
            )
        }
    )
    data.update(binary=digest(BIN), sweep=digest(SWEEP), development=ORIGINAL.name)
    versions_used = dict(versions(), keras=version("keras"), python=sys.version)
    return code, data, versions_used


def estimate():
    measured = {}
    tested = json.loads((OUT / "probe.json").read_bytes())
    for key in ("T", "T-L"):
        for path in ("000500.npz", "export.float.npz", "export/model.tflite"):
            if digest(OUT / "straight" / key / path) != digest(OUT / "split" / key / path):
                raise ValueError("smoke failed")
        if tested[key] != digest(OUT / "straight" / key / "export/model.tflite"):
            raise ValueError("unverified smoke export")
        timing = json.loads((OUT / "straight" / key / "timing.json").read_bytes())
        measured[key] = timing["steps"] / timing["seconds"]
    return measured


def lock(total):
    if PILOT or total != 60000:
        raise ValueError("full banks and reviewed schedule required")
    timing = estimate()
    code, data, requirements = pins()
    snapshot = {
        "code": fingerprint(code),
        "data": fingerprint(data),
        "requirements": fingerprint(requirements),
        "sources": code,
        "inputs": data,
        "versions": requirements,
        "steps": total,
        "steps_per_second": timing,
        "seed": SEED,
        "checkpoints": [total // 2, total],
        "mining": stages(total),
        "models": ["T", "T-L"],
        "recipe": digest(HERE.parents[1] / "docs/wake-word-model-v2.md"),
        "rules": digest(HERE.parents[1] / "docs/wake-word-v2.md"),
        "selection": digest(HERE.parents[1] / "docs/wake-word-bench.md"),
    }
    target = OUT / "freeze.json"
    if target.exists() and json.loads(target.read_bytes()) != snapshot:
        raise ValueError("already frozen")
    write(target, snapshot)
    print("locked", digest(target), timing)


def launch(script, *args):
    code = (
        "import sys,runpy;sys.path[:]=sys.argv[1].split(':');"
        "sys.argv=sys.argv[2:];runpy.run_path(sys.argv[0],run_name='__main__')"
    )
    subprocess.run(
        [
            sys.executable,
            "-Bu",
            "-c",
            code,
            ":".join(sys.path),
            str(HERE / script),
            *map(str, args),
        ],
        check=True,
    )


def train():
    if not (OUT / "freeze.json").exists():
        lock(60000)
    start = time.monotonic()
    spec = json.loads((OUT / "freeze.json").read_bytes())
    total = spec["steps"]
    if tuple(map(fingerprint, pins())) != tuple(spec[x] for x in ("code", "data", "requirements")):
        raise ValueError("frozen inputs changed")
    for step in sorted(spec["mining"] + spec["checkpoints"]):
        for name in spec["models"]:
            directory = OUT / "runs" / name
            if not (directory / f"done-{step}").exists():
                if time.monotonic() - start > 980:
                    return
                launch("fit.py", name, "runs", step, total, start)
                if not (directory / f"done-{step}").exists():
                    return
            if step in spec["mining"] and not (directory / f"hard-{step}.sha256").exists():
                if time.monotonic() - start > 650:
                    return
                launch("mine.py", name, step, total, start)
                if not (directory / f"hard-{step}.sha256").exists():
                    return
    write(
        OUT / "trained.json",
        {
            f"{n}-{s}": digest(OUT / "exports" / f"{n}-{s}" / "model.tflite")
            for n in spec["models"]
            for s in spec["checkpoints"]
        },
    )


if __name__ == "__main__":
    if len(sys.argv) > 1:
        lock(int(sys.argv[1]))
    else:
        train()

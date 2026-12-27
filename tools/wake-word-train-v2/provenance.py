# SPDX-License-Identifier: MIT OR Apache-2.0
from collections import Counter
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from corpus import SPLIT
from inputs import BASE, BIN, HERE, OUT, PREP, ROOT, SEED, MULTI, digest, write
from labels import PINS
from wwt import bundle, manifest, window
from wwt.train import processor

STAGE = ROOT / "run/port/tools/wake-word-train"


def corpora():
    source = Path(json.loads((BASE / "dev-soak.json").read_bytes())["trainer"]) / "corpora.json"
    if digest(source) != "8acba2c414d8168a45483538ccb300664601345789e69983207ef3f54a609fbb":
        raise ValueError("voice rights changed")
    known = manifest.by_id(manifest.load_manifest(source))
    entries = {}
    for part in ("train", "validate", "test"):
        for bank in ("speech", "noise", "voices", "rir"):
            if (part == "test" and bank not in ("speech", "noise")) or (
                bank == "rir" and part == "train"
            ):
                continue
            used = json.loads((PREP / f"stage-{bank}-{part}.json").read_bytes())["used"]
            for name, details in used.items():
                target = entries.setdefault(
                    name, {"use": [], "files": [], "item_licenses": Counter()}
                )
                use = "train" if part == "train" else "select"
                if use not in target["use"]:
                    target["use"].append(use)
                if name == "librispeech" and "select" not in target["use"]:
                    target["use"].append("select")
                target["files"].extend(details["files"])
                target["item_licenses"].update(details["item_licenses"])
    result = [bundle.describe(known[name], job) for name, job in entries.items()]
    rights = json.loads((BASE / "rights-soak.json").read_bytes())
    for name, title, uses, meta, address in [
        (
            "collective",
            "Wake Word Collective Okay Nabu",
            ["train", "select"],
            ROOT / "dl/nabu_meta.json",
            "rhasspy/okay-nabu",
        ),
        ("vox", "VoxPopuli Czech", ["select"], ROOT / "dl/astra/vox", "facebook/voxpopuli"),
        ("whisper", "Whisper small.en", ["train"], None, "Systran/faster-whisper-small.en"),
    ]:
        licence, url, attribution = rights[name]
        if meta:
            revision = json.loads(meta.read_bytes())["sha"]
            files = [
                {
                    "name": "inventory.json",
                    "url": f"https://huggingface.co/api/datasets/{address}/revision/{revision}",
                    "sha256": digest(meta),
                }
            ]
        else:
            files = [
                {
                    "name": file,
                    "url": url.replace("/tree/", "/resolve/") + "/" + file,
                    "sha256": pin,
                }
                for file, pin in PINS.items()
            ]
        result.append(
            {
                "id": name,
                "title": title,
                "kind": "speech",
                "license": licence,
                "files": files,
                "non_commercial": False,
                "evidence_url": url.split("#")[0],
                "attribution": attribution,
                "use": uses,
                "derived_from": [],
            }
        )
    source = json.loads((MULTI / "multi-speech-train.json").read_bytes())
    address = "https://huggingface.co/datasets/google/fleurs"
    result.append(
        {
            "id": "fleurs",
            "title": "FLEURS training speech",
            "kind": "speech",
            "license": "CC-BY-4.0",
            "files": [
                {
                    "name": "multi-speech-train.json",
                    "url": f"{address}/tree/{source['revision']}/data",
                    "sha256": digest(MULTI / "multi-speech-train.json"),
                },
                {
                    "name": "multi-speech-train.bin",
                    "url": f"{address}/tree/{source['revision']}/data",
                    "sha256": source["sha256"],
                },
            ],
            "non_commercial": False,
            "evidence_url": f"{address}/tree/{source['revision']}",
            "attribution": "Google, FLEURS, CC BY 4.0. Training excerpts resampled and mixed.",
            "use": ["train"],
            "derived_from": [],
        }
    )
    bundle.check_training_corpus(
        {"non_commercial": False, "statement": bundle.NOTE, "corpora": result},
        uses=bundle.WINDOW_USES,
    )
    return result


def calibration(point):
    if point is None:
        return None
    return {
        "cutoff": point["cutoff"],
        "armed_hours": point["armed"],
        "speech_accepts_per_hour": point["speech_false_accepts_per_hour"],
        "missed_worst": point["worst"],
        "missed": point["pooled"],
    }


def invoke(directory, destination, passed):
    result = subprocess.run(
        [sys.executable, "-IB", STAGE / "run.py", "pack", directory, destination],
        capture_output=True,
        text=True,
        check=False,
    )
    print(directory.name, passed, result.returncode, result.stdout, result.stderr)
    if passed:
        if result.returncode or digest(destination / "model.tflite") != digest(
            directory / "model.tflite"
        ):
            raise ValueError("pack failed")
    elif (
        not result.returncode
        or destination.exists()
        or not any(
            reason in result.stderr
            for reason in (
                "did not keep the limits",
                "did not pass its verification",
                "calibration accepts speech too often",
                "selection on development accepts speech too often",
            )
        )
    ):
        raise ValueError("unexpected pack result")
    return result.stderr.strip()


def refuse(directory, report):
    with tempfile.TemporaryDirectory(dir=OUT) as root:
        source = Path(root) / "failing"
        shutil.copytree(directory, source)
        limits = dict(report["limits"], missed_clear=0.16)
        write(source / "report.json", dict(report, limits=limits, passed=True))
        reason = invoke(source, Path(root) / "rejected", False)
        if "did not keep the limits" not in reason:
            raise ValueError("wrong refusal")


def score_digest():
    from replay import ORIGINAL, SWEEP

    original = json.loads((ORIGINAL / "run.json").read_bytes())
    frozen = json.loads((OUT / "freeze.json").read_bytes())
    files = ("replay.py", "measure.py", "rank.py", "summary.py", "sweep.rs", "evaluate.py")
    sources = {f: digest(HERE / f) for f in files}
    if any(frozen["sources"][name] != value for name, value in sources.items()):
        raise ValueError("scoring changed")
    sources.update(
        bench=original["implementation"],
        binary=digest(BIN),
        sweep=digest(SWEEP),
        feeds=digest(HERE / "rehearse.py"),
        launcher=digest(HERE / "launch.sh"),
    )
    if any(sources[k] != frozen["inputs"][k] for k in ("binary", "sweep")):
        raise ValueError("executable changed")
    write(OUT / "score-code.json", sources)
    return digest(OUT / "score-code.json")


def pack(key, point, paired, score):
    directory = OUT / "exports" / key
    pin = digest(directory / "model.tflite")
    if pin != json.loads((OUT / "trained.json").read_bytes())[key]:
        raise ValueError("model drift")
    if window.inspect((directory / "model.tflite").read_bytes())["design"] != key.rsplit("-", 1)[0]:
        raise ValueError("wrong design")
    freeze = json.loads((OUT / "freeze.json").read_bytes())
    training = {
        "model_sha256": pin,
        "name": "okay_nabu",
        "phrase": "Okay Nabu",
        "seed": SEED,
        "processor": processor(min(os.sched_getaffinity(0))),
        "recipe": digest(OUT / "freeze.json"),
        "code": freeze["code"],
        "data": freeze["data"],
        "requirements": freeze["requirements"],
    }
    limits = {k: point[k] for k in bundle.LIMITS}
    passed = not point["failed"]
    report = {
        "schema": 2,
        "model_sha256": pin,
        "split": SPLIT,
        "score": score,
        "cutoff": point["cutoff"],
        "paired": paired["cutoff"] if paired else None,
        "calibration": {"standalone": calibration(point), "paired": calibration(paired)},
        "timing": {"step_ms": None, "unmeasured": "This model has never run on an Echo."},
        "unpaired": None
        if paired
        else "No improving paired point selected for this development export.",
        "limits": limits,
        "passed": passed,
    }
    if "selection" in bundle.WINDOW_REPORT:
        report["selection"] = calibration(point)
        report["timing"]["step_p95_ms"] = report["timing"].pop("step_ms")
    bundle.check_timing(report["timing"])
    write(directory / "training.json", training)
    write(directory / "report.json", report)
    write(directory / "corpora.json", corpora())
    shutil.copyfile(PREP.parent / "trainer/LICENSE", directory / "LICENSE")
    destination = OUT / "development-only" / "bundles" / key
    reason = invoke(directory, destination, passed)
    if passed:
        refuse(directory, report)
    return {"passed": passed, "reason": reason, "report": digest(directory / "report.json")}


def main():
    selection = json.loads((OUT / "sweep-selection.json").read_bytes())
    candidates = selection["candidates"]
    selected = selection["winner"]
    chosen_pair = None
    paths = [OUT / "sweep-selection.json", OUT / "parity.json", OUT / "feeds.json"]
    if selected:
        path = OUT / "paired-selection.json"
        pair = json.loads(path.read_bytes())
        paths.append(path)
        if pair["winner"]:
            chosen_pair = pair["candidates"][pair["winner"]]
    score = score_digest()
    (OUT / "development-only").mkdir(exist_ok=True)
    receipts = {}
    points = {}
    for key in sorted({r["model"] for r in candidates.values()}):
        valid = [
            r for r in candidates.values() if r["model"] == key and "cutoff" not in r["failed"]
        ]
        point = min(
            valid,
            key=lambda r: (
                len(r["failed"]),
                r["speech_false_accepts_per_hour"] > 0.10,
                r["worst"],
                r["pooled"],
                -r["cutoff"],
            ),
        )
        if selected and candidates[selected]["model"] == key:
            point = candidates[selected]
        receipts[key] = pack(
            key, point, chosen_pair if selected and point == candidates[selected] else None, score
        )
        points[key] = point
    write(OUT / "points.json", points)
    write(
        OUT / "development-only" / "pack.json",
        {
            "partition": "dev",
            "scope": "Development substitutes for calibration and test. Do not install.",
            "inspector": digest(STAGE / "wwt/window.py"),
            "packer": digest(STAGE / "wwt/bundle.py"),
            "inputs": {p.name: digest(p) for p in paths},
            "results": receipts,
        },
    )


if __name__ == "__main__":
    main()

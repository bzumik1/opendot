import argparse
from contextlib import ExitStack
from concurrent.futures import ThreadPoolExecutor
from itertools import islice
import fcntl
import json
import os
from pathlib import Path
import subprocess

from corpus import Partition, SPLIT
from freeze import sha
from development import development, ADDED
from preflight import digest, preflight, renderer, versions
from labels import label, load_asr
from runtime import Graph, Process, Trigger
from scenes import Bank, condition, simulated_tv
from soak import ALLOWED, SpeechBackground, UrbanBackground, external

STOCK = "0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891"
ROUND2 = "d33fae9b25489fa501fae9f3855934cc4090be8162f250fd12bad648c2706798"


def implementation(render=False):
    here = Path(__file__).parent
    files = [
        here / name
        for name in (
            "score.py",
            "preflight.py",
            "development.py",
            "breath.py",
            "held.py",
            "families.json",
            "corpus.py",
            "decode.py",
            "freeze.py",
            "runtime.py",
            "scenes.py",
            "src/main.rs",
            "Cargo.lock",
            "soak.py",
            "sdm.py",
            "meetings.py",
            "parliament.py",
            "urban.py",
            "labels.py",
            "metrics.py",
            "report.py",
        )
    ]
    if render:
        files.extend(renderer())
    return sha("".join(p.name + digest(p) for p in files).encode())


def models(stack, binary, configs):
    result = {}
    frontend = None
    for name, cfg in configs.items():
        cutoff = cfg["cutoff"]
        if type(cutoff) is not int or not 0 <= cutoff <= 255:
            raise ValueError("invalid cutoff")
        pins = {"stock": (STOCK, 247), "r2": (ROUND2, 179)}
        if name in pins and (cfg["kind"] != "rust" or (cfg["sha256"], cutoff) != pins[name]):
            raise ValueError("shipped comparator changed")
        paired = cfg.get("paired")
        if "paired" in cfg and (
            cfg["kind"] not in ("stream", "trigger")
            or type(paired) is not int
            or not 0 <= paired <= cutoff
        ):
            raise ValueError("invalid paired cutoff")
        if cfg["kind"] == "stream":
            args = [binary, "stream", cfg["model"], cfg["sha256"], str(cutoff)]
            if paired is not None:
                args.append(str(paired))
            proc = Process(args)
            stack.callback(proc.close)
            result[name] = proc
        elif cfg["kind"] == "rust":
            proc = Process([binary, "detect", cfg["model"], cfg["sha256"], str(cutoff)])
            stack.callback(proc.close)
            result[name] = proc
        elif cfg["kind"] in ("trigger", "cascade"):
            if frontend is None:
                frontend = Process([binary, "features"])
                stack.callback(frontend.close)
            model = Graph(Path(cfg["model"]), cfg["sha256"])
            verifier = None
            if cfg["kind"] == "cascade":
                verifier = Graph(Path(cfg["verifier"]), cfg["verifier_sha256"], True)
            result[name] = Trigger(frontend, model, cutoff, verifier, cfg.get("v"), paired)
        else:
            raise ValueError("detector type")
    if not result:
        raise ValueError("empty comparison")
    return result


def trials(part, prepared, panel, urban=None):
    if panel in ("raw", "moderate", "severe", "overlap"):
        if panel != "raw":
            if part.part == "dev":
                bank = Bank(prepared, "speech-validate" if panel == "overlap" else "noise-validate")
            elif urban is not None:
                bank = urban
            else:
                raise PermissionError("missing held background")
        for key, row in part.rows.items():
            if "decode" in row["quarantine"] or panel != "raw" and row["quarantine"]:
                continue
            pcm = part.read(key)
            meta = {k: row[k] for k in ("id", "group", "lang", "quarantine", "ext", "dbfs")}
            if panel != "raw":
                pcm, mix = condition(key, pcm, panel, bank, partition=part.part)
                meta.update(mix)
            yield pcm, meta
        return
    if part.part != "dev":
        raise PermissionError("diagnostic banks only")
    name = {
        "timed": "verify-validate-positive",
        "similar": "verify-validate-near_miss",
        "speech": "speech-validate",
        "noise": "noise-validate",
        "tv": "speech-validate",
        "room": "voice-validate-positive",
    }[panel]
    bank = Bank(prepared, name)
    if panel in ("tv", "room"):
        noise = Bank(prepared, "noise-validate")
    for i, item in enumerate(bank.items):
        pcm = bank[i]
        key = sha(f"{name}/{i}".encode())
        group = sha(f"{item['voice']}/{item['speaker']}".encode()) if "voice" in item else key
        meta = dict(id=key, group=group, lang="en", index=i)
        if panel == "timed":
            meta.update(start=item["start"], end=item["end"])
        if panel == "similar":
            meta.update(text=item["text"])
        if panel == "tv":
            pcm = simulated_tv(key, pcm, noise)
        if panel == "room":
            pcm, mix = condition(key, pcm, "moderate", noise, dry=True)
            meta.update(mix)
        yield pcm, meta


def receipt(run, panel, row):
    return sha(json.dumps([run, panel, row], sort_keys=True).encode())


def reference_sample(panel, key):
    return int(sha(f"reference/{panel}/{key}".encode()), 16) % 100 == 0


def compare_reference(part, row, panel, pcm, references):
    if references and reference_sample(panel, row["id"]):
        for name, detector in references.items():
            if row["answers"][name] != detector.score(pcm):
                part.record("void")
                raise ValueError("stream reference mismatch")
        row["reference"] = sorted(references)


def evaluate(
    part,
    detectors,
    cfg,
    panel,
    directory,
    urban=None,
    asr=None,
    references=None,
    speech=None,
    parallel=None,
):
    path = directory / (panel + ".jsonl")
    checksum = path.with_suffix(".sha256")
    if path.exists() and checksum.exists():
        if digest(path) != checksum.read_text().strip():
            raise ValueError("completed output changed")
        return
    tmp = path.with_suffix(".part")
    if path.exists() and not checksum.exists() and not tmp.exists():
        path.replace(tmp)
    previous = {}
    if tmp.exists():
        with tmp.open("r+b") as f:
            while line := f.readline():
                if not line.endswith(b"\n"):
                    f.truncate(f.tell() - len(line))
                    break
                row = json.loads(line)
                saved = row.pop("receipt")
                if saved != receipt(part.run, panel, row) or row["id"] in previous:
                    raise ValueError("invalid journal")
                previous[row["id"]] = row
    if panel == "breath":
        import breath

        stream = breath.trials(part, cfg, directory)
    elif panel == "similar" and part.part == "test":
        import held

        stream = held.trials(part, cfg)
    elif panel in ADDED:
        stream = development(part, cfg, panel)
    elif panel in ALLOWED.get(part.part, ()):
        stream = external(part, panel, cfg["exposures"][panel], previous)
    else:
        stream = trials(
            part, Path(cfg.get("prepared", ".")), panel, speech if panel == "overlap" else urban
        )

    def pending():
        for pcm, meta in stream:
            row = dict(meta, pcm=sha(pcm.tobytes()), samples=len(pcm))
            if row["id"] in previous:
                saved = previous.pop(row["id"])
                if any(saved[k] != v for k, v in row.items()):
                    raise ValueError("changed trial")
                continue
            if panel == "raw" and asr is not None:
                row["label"] = label(asr, pcm)
            if speech is not None and panel == speech.source:
                speech.store(row["id"], pcm.tobytes())
            yield pcm, row

    def answers():
        if parallel is None:
            for pcm, row in pending():
                row["answers"] = {name: detector.score(pcm) for name, detector in detectors.items()}
                compare_reference(part, row, panel, pcm, references)
                yield row
            return
        pool, second = parallel
        todo = pending()
        while batch := list(islice(todo, 2)):
            jobs = [
                (row, {name: pool.submit(d.score, pcm) for name, d in group.items()})
                for (pcm, row), group in zip(batch, (detectors, second))
            ]
            for row, tasks in jobs:
                row["answers"] = {name: task.result() for name, task in tasks.items()}
                yield row

    with tmp.open("a") as out:
        for row in answers():
            row["receipt"] = receipt(part.run, panel, row)
            print(json.dumps(row, sort_keys=True), file=out, flush=True)
            if part.sealed:
                os.fsync(out.fileno())
    if previous or not tmp.stat().st_size:
        raise ValueError("incomplete replay")
    tmp.replace(path)
    checksum.write_text(digest(path) + "\n")
    print(panel, digest(path), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("config", type=Path)
    parser.add_argument("--partition", choices=["dev", "cal", "test"], default="dev")
    parser.add_argument("--unblind-test", action="store_true")
    parser.add_argument("--open-calibration", action="store_true")
    parser.add_argument("--resume", action="store_true")
    parser.add_argument("--lock")
    parser.add_argument("--describe", action="store_true")
    parser.add_argument("--preflight", action="store_true")
    args = parser.parse_args()
    cfg = json.loads(args.config.read_bytes())
    if "trainer" in cfg:
        import sys

        sys.path.insert(0, cfg["trainer"])
        if renderer()[0].resolve() != (Path(cfg["trainer"]) / "wwt/speech.py").resolve():
            raise ValueError("renderer path")
    run = dict(
        config=digest(args.config),
        implementation=implementation(args.partition == "test" or "trainer" in cfg),
        renderer_sha256=digest(renderer()[0])
        if args.partition == "test" or "trainer" in cfg
        else None,
        versions=versions(),
        stream=sorted(n for n, c in cfg["models"].items() if c["kind"] == "stream"),
        exposures=cfg.get("exposures", {}),
        binary=digest(args.binary),
        split=SPLIT,
        partition=args.partition,
    )
    data = json.dumps(run, sort_keys=True).encode()
    key = sha(data)
    if args.describe:
        print(key)
        return
    if args.partition != "dev":
        required = ALLOWED[args.partition]
        secondary = ["breath", "similar"] if args.partition == "test" else []
        if (
            (not args.preflight and args.lock != key)
            or "asr" not in cfg
            or not any(c["kind"] == "stream" for c in cfg["models"].values())
            or any(c["kind"] not in ("rust", "stream", "cascade") for c in cfg["models"].values())
            or not {"stock", "r2"} <= set(cfg["models"])
            or cfg["panels"]
            != ["raw", *secondary, "moderate", "severe", *required]
            + (["overlap"] if args.partition == "test" else [])
            or set(cfg.get("exposures", {})) != {*required, "sonyc"}
        ):
            raise PermissionError("need matching lock and complete exposure manifest")
    if not cfg["panels"] or len(set(cfg["panels"])) != len(cfg["panels"]):
        raise ValueError("empty or duplicated panels")
    if args.partition == "dev" and set(cfg["panels"]) - {
        "raw",
        "breath",
        "moderate",
        "severe",
        "overlap",
        "timed",
        "room",
        "similar",
        "speech",
        "noise",
        "tv",
        *ADDED,
    }:
        raise ValueError("invalid development panel")
    if "breath" in cfg["panels"] and (
        cfg["panels"][0] != "raw"
        or not ("asr" in cfg or args.partition == "dev" and "labels" in cfg)
    ):
        raise ValueError("need raw first and independent labels")
    if args.partition == "test" and "command_voice" not in cfg:
        raise ValueError("missing reserved voice")
    subprocess.run([args.root / "bin/guard.sh", "120"], check=True)
    with ExitStack() as stack:
        lease = stack.enter_context(
            (args.root / "run/bench" / (args.partition + ".lock")).open("a")
        )
        fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.preflight:
            if args.unblind_test or args.open_calibration or args.partition == "dev":
                raise PermissionError(
                    "standalone preflight requires sealed partition without opening flags"
                )
        elif args.unblind_test != (args.partition == "test") or args.open_calibration != (
            args.partition == "cal"
        ):
            raise PermissionError("missing or wrong unblinding flag")
        for model in cfg["models"].values():
            if digest(Path(model["model"])) != model["sha256"]:
                raise ValueError("model digest")
        asr = load_asr(Path(cfg["asr"])) if "asr" in cfg else None
        detectors = models(stack, args.binary, cfg["models"])
        references = {}
        parallel = None
        if args.partition != "dev":
            if args.partition == "test":
                references = models(
                    stack,
                    args.binary,
                    {
                        n: dict(c, kind="trigger")
                        for n, c in cfg["models"].items()
                        if c["kind"] == "stream"
                    },
                )
            preflight(
                args.root,
                args.partition,
                cfg,
                args.root / "run/bench" / key,
                data,
                args.resume,
                detectors,
                references,
            )
            if args.preflight:
                print(key)
                return
        elif len(detectors) == 2 and all(c["kind"] == "rust" for c in cfg["models"].values()):
            second = models(stack, args.binary, cfg["models"])
            parallel = stack.enter_context(ThreadPoolExecutor(4)), second
        part = Partition(
            args.root, args.partition, key, args.unblind_test, args.open_calibration, args.resume
        )
        directory = part.base / key
        directory.mkdir(exist_ok=args.partition == "dev" or args.resume)
        (directory / "run.json").write_bytes(data)
        print(directory, flush=True)
        urban = UrbanBackground(part, cfg["exposures"]["sonyc"]) if part.sealed else None
        speech = None
        if part.part == "test":
            speech = SpeechBackground(part, cfg["exposures"]["vox"], directory)
        for panel in cfg["panels"]:
            evaluate(
                part, detectors, cfg, panel, directory, urban, asr, references, speech, parallel
            )
        part.record("complete")


if __name__ == "__main__":
    main()

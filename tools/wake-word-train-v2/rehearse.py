# SPDX-License-Identifier: MIT OR Apache-2.0
from contextlib import ExitStack, nullcontext, redirect_stdout
import io
from itertools import islice
import json
from pathlib import Path
import sys
import tempfile
from unittest.mock import patch

import corpus
from freeze import sha
import held
from inputs import BIN, OUT, PREP, ROOT, Source, digest, inventory, write
import meetings
from mine import ASR
import parliament
import preflight
from replay import config
import score
import sdm
import soak
import urban


def invoke(argv):
    with patch.object(sys, "argv", argv):
        score.main()


def standins(folder):
    base = folder / "run/bench"
    (folder / "dl/astra").mkdir(parents=True)
    (folder / "bin").mkdir()
    (folder / "bin/guard.sh").symlink_to(ROOT / "bin/guard.sh")
    base.mkdir(parents=True)
    ids, allowed = inventory()
    train = corpus.Partition(ROOT, "train", "rehearsal")
    labels = json.loads((OUT / "labels.json").read_bytes())
    chosen = list(
        islice(
            (
                key
                for key, spans in labels.items()
                if key in allowed
                and len(spans) == 1
                and len(corpus.intervals(train.read(key))) == 1
            ),
            6,
        )
    )
    records = []
    for i, key in enumerate(chosen):
        row = dict(train.rows[key], partition="cal" if i < 3 else "test")
        path = Path("dl/nabu") / row["lang"] / (key + row["ext"])
        (folder / path).parent.mkdir(exist_ok=True, parents=True)
        (folder / path).symlink_to(ROOT / path)
        records.append(row)
    path = base / "split.jsonl"
    path.write_text("".join(json.dumps(r) + "\n" for r in records))
    speech = Source("speech-train", ids)
    noise = Source("noise-train")
    media = {}
    for j, source in enumerate(("icsi", "ami", "vox-cal", "vox", "sonyc")):
        rows = []
        for k in range(2):
            pcm = noise[k][:160000] if source == "sonyc" else speech[speech.ids[2 * j + k]][:480000]
            uid = next(
                sha(f"standin/{source}/{k}/{z}".encode())
                for z in range(10000)
                if score.reference_sample(source, sha(f"standin/{source}/{k}/{z}".encode()))
            )
            media[uid] = pcm
            row = {"id": uid, "group": uid, "samples": len(pcm), "pcm": sha(pcm.tobytes())}
            if source == "icsi":
                row.update(sha256=row["pcm"], segments=[[0, len(pcm)]])
            elif source == "sonyc":
                row.update(reserved=bool(k))
            else:
                row.update(shard=0)
            rows.append(row)
        (base / (source + ".jsonl")).write_text("".join(json.dumps(r) + "\n" for r in rows))
    shard = {"rfilename": "cs/standin", "lfs": {"sha256": "0" * 64}, "size": 1}
    write(folder / "dl/astra/vox", {"sha": parliament.REVISION, "siblings": [shard]})
    return base, media, shard


def exercise(folder, model, cutoff, paired):
    base, media, shard = standins(folder)
    voice = PREP.parent / "corpora/en_US-kathleen-medium/en_US-kathleen-medium.onnx"
    near = Source("voice-train-near_miss")

    def fetch(root, source, row):
        return row["sha256"], media[row["id"]].tobytes()

    def source(name):
        return list(map(json.loads, (base / (name + ".jsonl")).read_text().splitlines()))

    def commands(path, jobs, *args):
        return [near[i].tobytes() for i in range(len(jobs))]

    def label(asr, pcm):
        return {
            "pcm": sha(pcm.tobytes()),
            "strength": "weak",
            "candidates": corpus.intervals(pcm),
            "asr": True,
        }

    original = corpus.Partition.read

    def interrupt(self, key):
        if (self.base / self.run / "raw.part").stat().st_size:
            raise InterruptedError("rehearsal interruption")
        return original(self, key)

    def replace(obj, key, value):
        stack.enter_context(patch.object(obj, key, value))

    outcomes = {}
    sys.path.insert(0, config()["trainer"])
    import wwt.speech

    with ExitStack() as stack:
        for module in (score, preflight, corpus):
            replace(module, "SPLIT", digest(base / "split.jsonl"))
        replace(parliament, "META", digest(folder / "dl/astra/vox"))
        replace(sdm, "shards", lambda f: [shard])
        replace(soak, "stage", lambda *a: nullcontext(folder / "dl/astra"))
        replace(meetings, "fetch", fetch)
        replace(sdm, "read", lambda *args: ((r, media[r["id"]].tobytes()) for r in source("ami")))
        replace(
            parliament,
            "read",
            lambda f, i, wanted, base: ((k, media[k].tobytes()) for k in list(wanted)),
        )
        replace(
            urban,
            "recordings",
            lambda p, v: ((r, media[r["id"]]) for r in source("sonyc") if r["reserved"] == v),
        )
        for module in (preflight, held):
            replace(module, "voice_files", lambda *a: voice)
        replace(wwt.speech, "speak", commands)
        replace(score, "load_asr", lambda path: object())
        replace(score, "label", label)
        for part, flag in (("cal", "--open-calibration"), ("test", "--unblind-test")):
            panels = (
                ["raw"]
                + (["breath", "similar"] if part == "test" else [])
                + ["moderate", "severe", *soak.ALLOWED[part]]
                + (["overlap"] if part == "test" else [])
            )
            models = dict(config()["models"])
            models["trained"] = {
                "kind": "stream",
                "cutoff": cutoff,
                "model": str(model),
                "sha256": digest(model),
            }
            if paired is not None:
                models["pair"] = dict(models["trained"], paired=paired)
            cfg = {
                "trainer": config()["trainer"],
                "panels": panels,
                "models": models,
                "asr": str(ASR),
                "command_voice": str(voice),
                "exposures": {
                    s: digest(base / (s + ".jsonl")) for s in (*soak.ALLOWED[part], "sonyc")
                },
            }
            config_path = base / (part + ".json")
            write(config_path, cfg)
            args = ["score.py", str(folder), str(BIN), str(config_path), "--partition", part]
            with redirect_stdout(io.StringIO()) as output:
                invoke(args + ["--describe"])
            pin = output.getvalue().strip()
            invoke(args + ["--preflight"])
            args += [flag, "--lock", pin]
            with patch.object(corpus.Partition, "read", interrupt):
                try:
                    invoke(args)
                except InterruptedError:
                    pass
                else:
                    raise RuntimeError("interruption missed")
            path = base / pin / "raw.part"
            prefix = path.read_bytes()
            if len(prefix.splitlines()) != 1:
                raise ValueError("unexpected progress")
            with path.open("ab") as f:
                f.write(b'{"truncated"')
            invoke(args + ["--resume"])
            if not path.with_suffix(".jsonl").read_bytes().startswith(prefix):
                raise ValueError("lost checkpoint")
            try:
                invoke(args + ["--resume"])
            except PermissionError:
                pass
            else:
                raise ValueError("completed run reopened")
            ledger = [json.loads(line) for line in (base / "access.jsonl").read_text().splitlines()]
            lifecycle = [
                r["action"]
                for r in ledger
                if r["part"] == part and r["action"] in ("open", "resume", "complete", "void")
            ]
            if lifecycle != ["open", "resume", "complete"]:
                raise ValueError("invalid lifecycle")
            trials, refs = {}, 0
            for panel in panels:
                path = base / pin / (panel + ".jsonl")
                values = list(map(json.loads, path.read_text().splitlines()))
                if not values or digest(path) != path.with_suffix(".sha256").read_text().strip():
                    raise ValueError("incomplete stand-in")
                trials[panel] = len(values)
                refs += sum("reference" in v for v in values)
            if part == "test" and not refs:
                raise ValueError("no independent replay")
            outcomes[part] = {
                "trials": trials,
                "references": refs,
                "lifecycle": lifecycle,
                "key": pin,
                "refused_reopen": True,
            }
    return outcomes


def build_feeder():
    import os
    import subprocess

    bench = Path(score.__file__).parent / "src/main.rs"
    source = bench.read_text()
    before, body = source.split("impl Streaming {")
    if body.count("pcm.chunks(STEP)") != 1 or body.count("index * STEP") != 1:
        raise ValueError("unexpected stream loop")
    body = body.replace("pcm.chunks(STEP)", "pcm.chunks(width)").replace(
        "index * STEP", "index * width"
    )
    body = body.replace(
        "let mut elapsed = 0;",
        'let width: usize = env::var("FEED").unwrap().parse().unwrap(); let mut elapsed = 0;',
    )
    data = (before + "impl Streaming {" + body).encode()
    binary = OUT / "feeds"
    paths = (ROOT / "run/astra-target/release/build").glob("*/*/out")
    subprocess.run(
        [
            Path.home() / ".cargo/bin/rustc",
            "--edition",
            "2024",
            "-O",
            "--extern",
            f"wake_word={ROOT}/run/bench/libwake_word.rlib",
            *[f"-Ldependency={d}" for d in sorted(paths)],
            "-",
            "-o",
            binary,
        ],
        env={**os.environ, "RUSTUP_TOOLCHAIN": "1.100.0"},
        input=data,
        check=True,
    )
    return sha(data)


def feed_check(job):
    from functools import lru_cache
    import os

    import numpy as np
    from replay import SWEEP, audio, command
    from runtime import Graph, Trigger

    key, pin = job
    model = OUT / "exports" / key / "model.tflite"
    vm = Graph(model, pin)

    @lru_cache(maxsize=2048)
    def predict(x):
        return vm(np.frombuffer(x, np.int8))

    with ExitStack() as stack:
        front = command(stack, BIN, "features")
        trace = command(stack, SWEEP, model, "trace")
        checks = []
        for paired in (None, 90):
            oracle = Trigger(front, lambda x: predict(x.tobytes()), 179, paired=paired)
            args = ["stream", model, pin, "179"] + (["90"] if paired else [])
            feeds = []
            for width in (80, 160, 320):
                with patch.dict(os.environ, FEED=str(width)):
                    feeds.append((width, command(stack, OUT / "feeds", *args)))
            checks.append((oracle, feeds))
        counts = {}
        for panel in ("raw", "breath"):
            trials = windows = 0
            hits = [0, 0]
            for i, (row, pcm) in enumerate(audio(panel)):
                if i % 127:
                    continue
                for offset in (0, 37, 223, 559):
                    cut = pcm[offset:]
                    rows = np.pad(front.features(cut), ((189, 0), (0, 0)), constant_values=-128)
                    ref = [
                        predict(rows[j : j + 193].tobytes()) for j in range(0, len(rows) - 192, 4)
                    ]
                    if trace.score(cut) != ref:
                        raise ValueError(("feed trace", key, panel, row["id"], offset))
                    windows += len(ref)
                    for index, (oracle, feeds) in enumerate(checks):
                        expected = oracle.score(cut)
                        hits[index] += len(expected["events"])
                        for width, proc in feeds:
                            if proc.score(cut) != expected:
                                raise ValueError((key, panel, row["id"], offset, index, width))
                    trials += 1
            counts[panel] = {"trials": trials, "windows": windows, "hits": hits}
            print(key, panel, counts[panel])
    return key, {"model": pin, "counts": counts}


def feeds():
    from concurrent.futures import ProcessPoolExecutor
    import multiprocessing as mp
    import os

    from wwt import window

    pins = json.loads((OUT / "trained.json").read_bytes())
    for key, pin in pins.items():
        path = OUT / "exports" / key / "model.tflite"
        contract = window.inspect(path.read_bytes())
        if digest(path) != pin or contract["design"] != key.rsplit("-", 1)[0]:
            raise ValueError(key)
        print(key, pin, contract)
    source = build_feeder()
    os.environ["TF_NUM_INTRAOP_THREADS"] = "1"
    with ProcessPoolExecutor(4, mp_context=mp.get_context("fork")) as pool:
        results = dict(pool.map(feed_check, pins.items()))
    write(
        OUT / "feeds.json", {"source": source, "binary": digest(OUT / "feeds"), "results": results}
    )


def main():
    if sys.argv[1:] == ["feeds"]:
        return feeds()
    selection = json.loads((OUT / "sweep-selection.json").read_bytes())
    key = (
        selection["winner"].split("@")[0]
        if selection["winner"]
        else sorted(json.loads((OUT / "points.json").read_bytes()))[0]
    )
    directory = OUT / "exports" / key
    report = json.loads((directory / "report.json").read_bytes())
    paired = report["paired"] if selection["winner"] else 90
    with tempfile.TemporaryDirectory(dir=OUT) as root:
        results = exercise(Path(root), directory / "model.tflite", report["cutoff"], paired)
        results["standin"] = {
            "model": key,
            "cutoff": report["cutoff"],
            "paired": paired,
            "selected": bool(selection["winner"]),
        }
        write(OUT / "rehearsal.json", results)
        print(results)


if __name__ == "__main__":
    main()

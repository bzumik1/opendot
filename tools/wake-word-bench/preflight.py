import hashlib
from importlib import import_module, metadata
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import numpy as np

from corpus import SPLIT
from freeze import checked
from soak import overlap_inventory
from held import voice_files
import parliament
import sdm
import urban


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def versions():
    result = {}
    for package in (
        "numpy",
        "av",
        "faster-whisper",
        "tensorflow",
        "piper-tts",
        "onnxruntime",
        "pyarrow",
        "ctranslate2",
    ):
        choices = ("tensorflow", "tensorflow-cpu") if package == "tensorflow" else (package,)
        result[package] = None
        for name in choices:
            try:
                result[package] = metadata.version(name)
                break
            except metadata.PackageNotFoundError:
                pass
    return result


def renderer():
    import wwt.speech

    folder = Path(wwt.speech.__file__).parent
    return [folder / x for x in ("speech.py", "audio.py", "common.py")]


def writable(folder):
    with tempfile.TemporaryFile(dir=folder) as f:
        f.write(b"probe")
        f.flush()
        os.fsync(f.fileno())


def inventory(root, partition, cfg):
    base = root / "run/bench"
    rows = list(map(json.loads, checked(base / "split.jsonl", SPLIT).splitlines()))
    selected = [r for r in rows if r["partition"] == partition and "decode" not in r["quarantine"]]
    if not selected:
        raise ValueError("empty partition")
    for row in selected:
        path = root / "dl/nabu" / row["lang"] / (row["id"] + row["ext"])
        if digest(path) != row["source_sha256"]:
            raise ValueError("source changed")
    folder = root / "dl/astra"
    meta = json.loads(checked(folder / "vox", parliament.META))
    if meta["sha"] != parliament.REVISION:
        raise ValueError("wrong Czech release")
    shards = [r for r in meta["siblings"] if r["rfilename"].startswith("cs/")]
    staged = [("sonyc.tar.gz", 307235372, urban.ARCHIVE)]
    for prefix, records in [
        ("vox", shards),
        ("sdm", sdm.shards(folder) if partition == "test" else []),
    ]:
        staged.extend(
            (f"{prefix}{i}.parquet", r["size"], r["lfs"]["sha256"]) for i, r in enumerate(records)
        )
    for name, size, pin in staged:
        path = folder / name
        if path.exists() and (path.stat().st_size != size or digest(path) != pin):
            raise ValueError("staged input changed")
    for source, pin in cfg["exposures"].items():
        rows = list(map(json.loads, checked(base / (source + ".jsonl"), pin).splitlines()))
        if source == "vox":
            backgrounds = overlap_inventory(rows)
            if (
                max(r["samples"] for r in backgrounds)
                < max(r["seconds"] for r in selected if not r["quarantine"]) * 16000
            ):
                raise ValueError("short competing speech")
        ids = [
            r["id"]
            for r in rows
            if "pcm" in r and (source != "sonyc" or r["reserved"] == (partition == "cal"))
        ]
        if not ids or len(ids) != len(set(ids)):
            raise ValueError("invalid exposure")
    writable(folder)
    writable(base)
    need = max(size for _, size, _ in staged) + 640 * 1048576
    if shutil.disk_usage(folder).free < need:
        raise OSError("insufficient scratch")
    subprocess.run([root / "bin/guard.sh", str((need + 1048575) // 1048576)], check=True)


def dependencies(root, partition, cfg):
    for name in ("av", "faster_whisper", "pyarrow.parquet", "decode", "report", "breath"):
        import_module(name)
    if partition == "test" and not all(versions().values()):
        raise ValueError("incomplete test package versions")
    if not shutil.which("curl"):
        raise ValueError("curl unavailable")
    if partition == "test":
        from piper_tts import SynthesisConfig
        from wwt.speech import load, speak

        if not callable(SynthesisConfig) or not callable(speak):
            raise ValueError("Piper renderer unavailable")
        load(voice_files(root, cfg), 26001226)


def check_run(directory, data, resume):
    if directory.exists():
        if not resume or not directory.is_dir():
            raise PermissionError("unexpected run directory")
        writable(directory)
        manifest = directory / "run.json"
        if manifest.exists() and manifest.read_bytes() != data:
            raise ValueError("changed run")
    ledger = directory.parent / "access.jsonl"
    if ledger.exists():
        if not os.access(ledger, os.W_OK):
            raise PermissionError("read-only ledger")
        for entry in map(json.loads, ledger.read_text().splitlines()):
            if entry["part"] == json.loads(data)["partition"] and entry["action"] == "void":
                raise PermissionError("voided comparison")


def preflight(root, partition, cfg, directory, data, resume, detectors, references):
    check_run(directory, data, resume)
    dependencies(root, partition, cfg)
    inventory(root, partition, cfg)
    silence = np.zeros(24000, "<i2")
    for name, detector in detectors.items():
        result = detector.score(silence)
        if name in references and result != references[name].score(silence):
            raise ValueError("preflight detector mismatch")

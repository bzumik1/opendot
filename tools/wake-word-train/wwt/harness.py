# SPDX-License-Identifier: MIT OR Apache-2.0
import os
import struct
import subprocess

from .common import HERE, Refused, parse_json, require

MANIFEST = HERE / "harness" / "Cargo.toml"


def build():
    given = os.environ.get("WWT_HARNESS")
    if given:
        require(os.path.isfile(given), "WWT_HARNESS does not name a file")
        return given
    target = os.environ.get("CARGO_TARGET_DIR") or str(HERE / "harness" / "target")
    command = ["cargo", "build", "--release", "--locked", "--quiet"]
    command += ["--manifest-path", str(MANIFEST), "--target-dir", target]
    try:
        subprocess.run(command, check=True)
    except (OSError, subprocess.CalledProcessError) as error:
        raise Refused(f"cannot build the harness: {error}") from None
    return os.path.join(target, "release", "opendot-wake-harness")


def frame(clips):
    parts = []
    for clip in clips:
        require(len(clip) % 2 == 0, "a clip has half a sample")
        parts.append(struct.pack("<I", len(clip) // 2))
        parts.append(clip)
    return b"".join(parts)


def call(binary, arguments, clips):
    result = subprocess.run(
        [binary, *arguments], input=frame(clips), capture_output=True, check=False
    )
    if result.returncode:
        raise Refused(result.stderr.decode(errors="replace").strip()[:500])
    return result.stdout


def load(binary, models):
    parts = []
    for data in models:
        parts += [struct.pack("<I", len(data)), data]
    result = subprocess.run(
        [binary, "load"], input=b"".join(parts), capture_output=True, check=False
    )
    if result.returncode:
        raise Refused(result.stderr.decode(errors="replace").strip()[:500])
    answers = result.stdout.decode().splitlines()
    require(len(answers) == len(models), "the harness did not answer for every model")
    return answers


def features(binary, clips):
    data = call(binary, ["features"], clips)
    rows = []
    at = 0
    for _ in clips:
        require(at + 4 <= len(data), "the harness gave too few features")
        size = struct.unpack_from("<I", data, at)[0] * 80
        require(at + 4 + size <= len(data), "the harness gave too few features")
        rows.append(data[at + 4 : at + 4 + size])
        at += 4 + size
    require(at == len(data), "the harness gave too many features")
    return rows


def detect(binary, model, digest, cutoff, clips):
    output = call(binary, ["detect", str(model), digest, str(cutoff)], clips)
    lines = [parse_json(line, "the harness output") for line in output.splitlines()]
    require(len(lines) == len(clips) + 1, "the harness did not answer for every clip")
    return lines[:-1], lines[-1]

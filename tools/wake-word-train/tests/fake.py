# SPDX-License-Identifier: MIT OR Apache-2.0
import copy
import functools
import gzip
import hashlib
import io
import json
import math
import struct
import tarfile
import wave
import zipfile

from tests import fixture
from wwt import manifest, recipe

RATE = fixture.RATE
ZERO = "http://creativecommons.org/publicdomain/zero/1.0/"
CARD = b"""# Model card

* License: CC0

## Training

Trained from scratch.
"""
BY_NC = "http://creativecommons.org/licenses/by-nc/3.0/"


def tone(frequency, seconds, level=8000):
    count = round(seconds * RATE)
    step = 2 * math.pi * frequency / RATE
    values = [round(level * math.sin(step * at)) for at in range(count)]
    return struct.pack(f"<{count}h", *values)


def wav(samples):
    data = io.BytesIO()
    with wave.open(data, "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(RATE)
        file.writeframes(samples)
    return data.getvalue()


def zipped(entries):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as archive:
        for name, content in entries.items():
            archive.writestr(zipfile.ZipInfo(name), content)
    return data.getvalue()


def tarred(entries):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as archive:
        for name, content in entries.items():
            member = tarfile.TarInfo(name)
            member.size = len(content)
            archive.addfile(member, io.BytesIO(content))
    return gzip.compress(data.getvalue(), mtime=0)


@functools.cache
def contents():
    room = {}
    for number in range(40):
        response = bytearray(800)
        response[100:102] = struct.pack("<h", 20000)
        response[400:402] = struct.pack("<h", 2000 + number)
        room[f"rooms/small/R{number:03}/a.wav"] = wav(bytes(response))
    facts, clips = {}, {}
    for number in range(60):
        licence = BY_NC if number % 3 == 0 else ZERO
        facts[str(number)] = {"license": licence, "uploader": f"u{number}"}
        seed = 100 + number
        clips[f"clips/{number}.wav"] = wav(fixture.noise(1.5, 3000, seed))
    held = {
        "./validation_list.txt": [f"yes/v{number}.wav" for number in range(600)],
        "./testing_list.txt": [f"yes/t{number}.wav" for number in range(600)],
    }
    words = {name: "\n".join(lines).encode() for name, lines in held.items()}
    words["./yes/v1.wav"] = words["./yes/t1.wav"] = wav(tone(200, 0.6))
    words["./_background_noise_/x.wav"] = wav(tone(200, 0.6))
    for number in range(12):
        words[f"./yes/k{number}.wav"] = wav(tone(300 + 20 * number, 0.6))
    speech = {
        f"{split}.tar.gz": tarred(
            {
                f"{split}/r{reader}/{part}.wav": wav(
                    tone(150 + 40 * reader + at, 3 + part)
                )
                for reader in range(2)
                for part in range(2)
            }
        )
        for at, split in enumerate(recipe.SPLITS)
    }
    return {
        "a_noise": {
            f"{split}.zip": zipped({f"{split}.wav": wav(fixture.noise(4, 2500, at))})
            for at, split in enumerate(recipe.SPLITS)
        },
        "a_mixed": {
            "clips.zip": zipped(clips),
            "facts.zip": zipped({"facts.json": json.dumps(facts)}),
        },
        "a_room": {"rooms.zip": zipped(room)},
        "a_reader": speech,
        "a_word": {"words.tar.gz": tarred(words)},
        "a_voice": {
            "voice.onnx": b"voice",
            "voice.onnx.json": b"{}",
            "MODEL_CARD": CARD,
        },
    }


KINDS = {
    "a_noise": "noise",
    "a_mixed": "noise",
    "a_room": "rir",
    "a_reader": "speech",
    "a_word": "speech",
    "a_voice": "voice",
}


def corpora():
    shipped = manifest.load_manifest()
    result = []
    for name, files in contents().items():
        corpus = {
            "id": name,
            "title": name,
            "kind": KINDS[name],
            "license": "CC0-1.0",
            "evidence_url": "https://example.org/",
            "attribution": "Made by the test",
            "files": [
                {
                    "name": file,
                    "url": f"https://example.org/{name}/{file}",
                    "size": len(data),
                    "sha256": hashlib.sha256(data).hexdigest(),
                }
                for file, data in files.items()
            ],
            "derived_from": [],
        }
        if name == "a_voice":
            corpus["base_voice"] = "none"
            corpus["derived_from"] = [
                {
                    "title": "Nothing",
                    "license": "CC0-1.0",
                    "url": "https://example.org/",
                    "attribution": "Nobody",
                }
            ]
        if name == "a_mixed":
            corpus["per_item"] = {
                "file": "facts.zip",
                "member": "facts.json",
                "field": "license",
                "allow": {ZERO: "CC0-1.0"},
            }
        result.append(corpus)
    return manifest.check_manifest(shipped | {"corpora": result})


def plan(corpora):
    result = copy.deepcopy(recipe.load_recipe(recipe.RECIPE, manifest.load_manifest()))
    speakers = {"train": [0, 3], "validate": [4, 5], "test": [6, 7]}
    result["speech"] |= {
        "texts": ["Go on"],
        "near_misses": ["Go off", "Go in"],
        "voices": {
            split: [{"corpus": "a_voice", "speakers": speakers[split], "weight": 1}]
            for split in recipe.SPLITS
        },
        "clips": {split: {"positive": 12, "near_miss": 8} for split in recipe.SPLITS},
    }
    result["audio"] = {
        "speech": {
            split: [
                {"corpus": "a_reader", "files": [f"{split}.tar.gz"], "members": "*.wav"}
            ]
            for split in recipe.SPLITS
        },
        "noise": {
            split: [
                {"corpus": "a_noise", "files": [f"{split}.zip"], "members": "*.wav"},
                {"corpus": "a_mixed", "files": ["clips.zip"], "members": "clips/*"},
            ]
            for split in recipe.SPLITS
        },
        "rir": {
            "corpus": "a_room",
            "rooms": ["small"],
            "count": dict.fromkeys(recipe.SPLITS, 5),
        },
        "keywords": {"corpus": "a_word", "file": "words.tar.gz", "clips_per_stream": 5},
    }
    return recipe.check_recipe(result, corpora)


def write(work):
    for name, files in contents().items():
        folder = work / "corpora" / name
        folder.mkdir(parents=True)
        for file, data in files.items():
            (folder / file).write_bytes(data)


def speak_chunk(task):
    path, jobs, seed, _ = task
    if path.read_bytes() != b"voice":
        raise ValueError(path)
    results = []
    for at, job in enumerate(jobs):
        pitch = 400 if job["text"] == "Go on" else 900
        pitch += 10 * job["speaker"] + (seed + at) % 7
        results.append(None if at == 3 else tone(pitch, 0.6 * job["length_scale"]))
    return results

# SPDX-License-Identifier: MIT OR Apache-2.0
import hashlib
import json
from pathlib import Path

from corpus import SPLIT, Partition, intervals
from freeze import checked
import numpy as np

ROOT = Path("/workspace/od-wakeword3")
BASE = ROOT / "run/bench"
OUT = ROOT / "run/train"
PREP = Path("/workspace/od-wakeword2/run/prepared")
HERE = Path(__file__).resolve().parent
BIN = ROOT / "run/astra-target/release/wake-word-bench"
PINS = {
    "speech-train": "95b0eee698cbf25f0f712c8968498b2bf0d81376f8674fce0590d8a5ef5589dd",
    "noise-train": "d2886d5dc189af4dc21dbdfba82cdfb79301baf49a80504bf47b90d1f966f021",
    "voice-train-positive": "5d7fca6e265c6997ef4e6ba6e41c7d0037a2ed26505961a9ef53747a373bcdf1",
    "voice-train-near_miss": "32fedced95ef566fbfb3bbd8c15098740babc510756b75b4e400b052b17cc10d",
}
RESERVED = "57ae74ecbd69cf50136ee86dc5d5fe94df1ba1cc1063af29bec99f846d6f09a0"
FAMILIES = HERE.parent / "wake-word-bench/families.json"


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def write(path, data):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, sort_keys=True) + "\n")
    tmp.replace(path)


def audit(items, excluded, humans, split):
    held = {r["index"] for r in excluded}
    readers = {r["group"] for r in excluded}
    forbidden = {r["group"] for r in split if r["partition"] != "train" or r["verifier"]}
    allowed = {
        r["id"]: r["group"] for r in split if not r["quarantine"] and r["group"] not in forbidden
    }
    for i, reader in items:
        if i in held or reader in readers:
            raise ValueError("reserved reader or item")
    for key, group in humans:
        if allowed.get(key) != group:
            raise ValueError("excluded upload")


def inventory():
    excluded = json.loads(checked(BASE / "speech-train-dev.json", RESERVED))
    rows = list(map(json.loads, checked(BASE / "split.jsonl", SPLIT).splitlines()))
    humans = [
        (r["id"], r["group"])
        for r in rows
        if r["partition"] == "train" and not r["verifier"] and not r["quarantine"]
    ]
    held = {r["index"] for r in excluded}
    if (len(held), len({r["group"] for r in excluded})) != (2083, 79):
        raise ValueError("reader inventory")
    items = [(i, None) for i in range(32097) if i not in held]
    audit(items, excluded, humans, rows)
    for probe in [(excluded[0]["index"], None), (items[0][0], excluded[0]["group"])]:
        try:
            audit([probe], excluded, [], rows)
        except ValueError:
            continue
        raise RuntimeError("exclusion failure")
    return [i for i, _ in items], dict(humans)


class Source:
    def __init__(self, name, permitted=None, verify=False):
        self.path_name = name
        index = json.loads(checked(PREP / (name + ".json"), PINS[name]))
        self.items = index["items"]
        self.offset = np.cumsum([0] + [r["length"] for r in self.items])
        path = PREP / (name + ".bin")
        if verify and digest(path) != index["sha256"]:
            raise ValueError(name)
        self.pcm = np.memmap(path, dtype="<i2", mode="r")
        if len(self.pcm) != self.offset[-1] or index["width"] != 2:
            raise ValueError("bank size")
        if name == "speech-train" and (len(self.items) != 32097 or permitted != inventory()[0]):
            raise ValueError("unsafe speech index")
        self.ids = list(range(len(self.items))) if permitted is None else permitted
        if name == "speech-train":
            flagged = set(map(int, json.loads((OUT / "quarantine.json").read_bytes())))
            self.ids = [i for i in self.ids if i not in flagged]
        self.allowed = frozenset(self.ids)
        self.pin = index["sha256"]
        self.stamp = (path.stat().st_size, path.stat().st_mtime_ns, path.stat().st_ino)

    def __getitem__(self, i):
        if i not in self.allowed:
            raise ValueError("forbidden item")
        return np.asarray(self.pcm[self.offset[i] : self.offset[i + 1]])


def prepare():
    ids, humans = inventory()
    print(len(ids), len(humans), "both injected exclusions refused")
    pins = {}
    for name in PINS:
        bank = Source(name, ids if name == "speech-train" else None, True)
        pins[name] = [bank.pin, bank.stamp]
        print(name, len(bank.ids), pins[name])
        if "voice" in name:
            held = json.loads(
                checked(
                    FAMILIES, "e29abadd36000aba28db9c0d0778657844c5778eb35fbf84996c786a4f8e284b"
                )
            )["held"]
            texts = [t.lower() for lang in held.values() for group in lang.values() for t in group]
            if any(t in item["text"].lower() for item in bank.items for t in texts):
                raise ValueError("held text")
    write(OUT / "banks.json", pins)
    data = Partition(ROOT, "train", "labels")
    labels = {}
    for i, key in enumerate(humans):
        raw = data.read(key)
        spans = [
            [x["start"], x["end"]] for x in intervals(raw) if 5600 <= x["end"] - x["start"] <= 40000
        ]
        if spans:
            labels[key] = spans
        if i % 500 == 0:
            print("labelled", i, len(labels))
    write(OUT / "labels.json", labels)
    print(
        "files", len(labels), "regions", sum(map(len, labels.values())), digest(OUT / "labels.json")
    )


if __name__ == "__main__":
    import time

    from render import main
    from readers import main as check_readers

    started = time.monotonic()
    check_readers()
    prepare()
    if time.monotonic() - started < 900:
        main(started)

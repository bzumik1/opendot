# SPDX-License-Identifier: MIT OR Apache-2.0
import gc
import hashlib
import json
import os
from pathlib import Path

from corpus import SPLIT, Partition
from freeze import HELD, checked
import numpy as np

ROOT = Path("/workspace/od-wakeword3")
BASE = ROOT / "run/bench"
SEED = 26001227
ROUND = ROOT / "run/round4"
OLD = ROOT / "run/train"
PILOT = os.environ.get("RUN_KIND", "full") == "pilot"
OUT = ROUND / "astra" / ("pilot" if PILOT else "full")
MULTI = ROUND / "data"
EXTRA = {
    "multi-speech-train": "8c40f95b865dce49f7106445f0428e5dc4dfcf8f51f0c614a8391ef36516a9b1",
    "multi-human-train": "7295f8cdd4b0a8011c763425ef913acc15f5f057ebef59a5bb4b19d34f99e26f",
    "multi-human-dev": "5df82a2e2c70a8619373b0c270a11d7da6747e55fb8f46b22c1bb7e75931b5a6",
}
LISTS = {
    "multi-human-train": "34c0974751682b76601e3df60896b6050bc331f4f7ffb2eba33b9dc885da7e07",
    "multi-human-dev": "d509bb5d4d29395782bb2ff99da3a32ea85d771202c6f919273ce3ca359d9143",
}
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
    forbidden = {
        r["group"]
        for r in split
        if r["partition"] != "train" or (PILOT and r["verifier"]) or r.get("lang") in HELD
    }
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
        if r["partition"] == "train"
        and not (PILOT and r["verifier"])
        and r["lang"] not in HELD
        and not r["quarantine"]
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
        if name not in PINS and name not in EXTRA:
            raise KeyError(name)
        self.path_name = name
        folder = MULTI if name in EXTRA else PREP
        manifest = folder / (name + ".json")
        self.index_pin = PINS[name] if name in PINS else EXTRA[name]
        index = json.loads(checked(manifest, self.index_pin))
        self.items = index["items"]
        self.offset = np.cumsum([0] + [r["length"] for r in self.items])
        path = folder / (name + ".bin")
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
        if name in EXTRA:
            if len({r["id"] for r in self.items}) != len(self.items):
                raise ValueError("duplicate multilingual item")
            if not self.ids or any(not r["lang"] or r["length"] <= 0 for r in self.items):
                raise ValueError("invalid multilingual bank")
            if name in LISTS:
                plan = {
                    r["id"]: r
                    for r in map(
                        json.loads, checked(folder / (name + ".jsonl"), LISTS[name]).splitlines()
                    )
                }
                for row in self.items:
                    if any(row[k] != v for k, v in plan[row["id"]].items()):
                        raise ValueError("wrong session split")
                if name == "multi-human-train":
                    held = {r["session"] for r in plan.values() if r["lang"] in HELD}
                    self.ids = [i for i in self.ids if self.items[i]["session"] not in held]
        self.allowed = frozenset(self.ids)
        self.pin = index["sha256"]
        self.stamp = (path.stat().st_size, path.stat().st_mtime_ns, path.stat().st_ino)

    def __getitem__(self, i):
        if i not in self.allowed:
            raise ValueError("forbidden item")
        return np.asarray(self.pcm[self.offset[i] : self.offset[i + 1]])

    def record(self):
        return [self.pin, list(self.stamp), self.index_pin]


def open_banks(verify=False):
    ids, _ = inventory()
    pins = None if verify else json.loads((OUT / "banks.json").read_bytes())
    banks = {}
    for name in list(PINS) + ([] if PILOT else list(EXTRA)):
        src = Source(name, ids if name == "speech-train" else None, verify and name in EXTRA)
        if pins is not None and src.record() != pins[name]:
            raise ValueError("bank changed")
        banks[name] = src
    if not PILOT:
        train, dev = (banks[name].items for name in LISTS)
        for field in ("id", "session", "pcm"):
            if {r[field] for r in train}.intersection(r[field] for r in dev):
                raise ValueError("multilingual overlap")
        del banks["multi-human-dev"]
    return banks


def recording(part, metadata, banks, key):
    row = metadata[key]
    if "index" in row:
        return banks["multi-human-train"][row["index"]]
    try:
        return part.read(key)
    finally:
        gc.collect()


def training_rows(banks):
    part = Partition(ROOT, "train", "round4")
    metadata = {k: part.rows[k] for k in inventory()[1]}
    if "multi-human-train" in banks:
        src = banks["multi-human-train"]
        for i in src.ids:
            row = src.items[i]
            if row["id"] in metadata:
                raise ValueError("duplicate upload")
            metadata[row["id"]] = dict(row, group=row["session"], index=i)
    return part, metadata


def prepare():
    from evidence import build

    frozen = json.loads(
        checked(
            OLD / "freeze.json", "c9ba212f2b97afeda2f06d10aa0ca4a6473ae3172b8ae8369dca0f6020ccb3e7"
        )
    )["inputs"]
    for name in ("readers.json", "quarantine.json", "playback.npy"):
        (OUT / name).write_bytes(checked(OLD / name, frozen[name]))
    old = json.loads(checked(OLD / "banks.json", frozen["banks.json"]))
    banks = open_banks(True)
    for name in PINS:
        if banks[name].record()[:2] != old[name]:
            raise ValueError("original training inputs changed")
    records = {name: bank.record() for name, bank in banks.items()}
    if not PILOT:
        records["multi-human-dev"] = Source("multi-human-dev").record()
    write(OUT / "banks.json", records)
    build(banks)


if __name__ == "__main__":
    prepare()

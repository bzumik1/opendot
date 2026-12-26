import json
from pathlib import Path

import numpy as np

from freeze import checked, sha
from scenes import Bank

ADDED = ("speech-test", "speech-train", "noise-test", "vox-dev")


def development(part, cfg, panel):
    if part.part != "dev" or panel not in ADDED:
        raise PermissionError("development expansion only")
    if panel == "vox-dev":
        lines = checked(part.base / "vox-dev.jsonl", cfg["exposures"][panel]).splitlines()
        for row in map(json.loads, lines):
            with (part.base / f"remainder-{row['shard']}.s16").open("rb") as f:
                f.seek(row["offset"])
                data = f.read(2 * row["samples"])
            if sha(data) != row["pcm"]:
                raise ValueError("changed Czech reading")
            yield np.frombuffer(data, "<i2"), dict(id=row["id"], group=row["group"], lang="cs")
        return
    bank = Bank(Path(cfg["prepared"]), panel)
    if panel == "noise-test":
        items = json.loads(checked(part.base / "noise-test.json", cfg["exposures"][panel]))
        if len(items) != len(bank.items):
            raise ValueError("noise coverage")
        for i, row in enumerate(items):
            if sha(bank[i].tobytes()) != row["pcm"]:
                raise ValueError("noise item")
            yield (
                bank[i],
                dict(id=sha(f"{panel}/{i}".encode()), group=row["group"], lang="noise", index=i),
            )
        return
    for row in readers(part.base, cfg, panel):
        i = row["index"]
        if len(bank[i]) != row["samples"]:
            raise ValueError("wrong reader item")
        yield bank[i], dict(id=sha(f"{panel}/{i}".encode()), group=row["group"], lang="en", index=i)


def readers(base, cfg, panel):
    return json.loads(checked(base / (panel + "-dev.json"), cfg["exposures"][panel]))

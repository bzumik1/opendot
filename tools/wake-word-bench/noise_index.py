import csv
import io
import json
from pathlib import Path
import sys
import zipfile

import numpy as np

from freeze import checked, sha
from scenes import Bank


def index(r2, split="validate"):
    bank = Bank(r2 / "prepared", "noise-" + split)
    fsd = r2 / "corpora/fsd50k"
    files = {
        "metadata": "9a738e032546f9a2c6e3d04566928d04a65fb79b422cc9d78bb781723537bd19",
        "ground_truth": "db2396260a7b1fb06feb6ccac71685794fc89917d71c3a8d64a1de85c2cc0ebf",
    }
    with zipfile.ZipFile(io.BytesIO(checked(fsd / "FSD50K.metadata.zip", files["metadata"]))) as z:
        records = json.loads(z.read("FSD50K.metadata/eval_clips_info_FSD50K.json"))
    with zipfile.ZipFile(
        io.BytesIO(checked(fsd / "FSD50K.ground_truth.zip", files["ground_truth"]))
    ) as z:
        labels = csv.DictReader(z.read("FSD50K.ground_truth/eval.csv").decode().splitlines())
        music = {r["fname"] for r in labels if "Music" in r["labels"].split(",")}
    result = [
        dict(
            group=f"demand-{split}-{i // 10}" if split == "test" else f"demand-{i // 10}",
            music=False,
        )
        for i in range(20)
    ]
    for key in sorted(records, key=lambda x: x + ".wav"):
        row = records[key]
        if row["license"] != "http://creativecommons.org/publicdomain/zero/1.0/":
            continue
        owner = row.get("uploader") or key
        seed = json.dumps([20261222, "split", "fsd50k/" + owner], separators=(",", ":")).encode()
        draw = np.random.default_rng(int(sha(seed), 16)).random()
        if (split == "test" and draw >= 0.9) or (split == "validate" and 0.8 <= draw < 0.9):
            result.append(dict(group=sha(owner.encode()), music=key in music))
    if len(result) != len(bank.items):
        raise ValueError(f"{len(result)} expected {len(bank.items)}")
    for i, row in enumerate(result):
        row["pcm"] = sha(bank[i].tobytes())
    return result


if __name__ == "__main__":
    rows = index(Path(sys.argv[1]), *sys.argv[3:])
    print(len(rows), sum(r["music"] for r in rows))
    Path(sys.argv[2]).write_text(json.dumps(rows, sort_keys=True) + "\n")

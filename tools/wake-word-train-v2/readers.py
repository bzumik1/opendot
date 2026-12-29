# SPDX-License-Identifier: MIT OR Apache-2.0
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import re
import tarfile

from freeze import checked, sha
from inputs import BASE, OUT, PINS, PREP, RESERVED, audit, digest, inventory, write


def archive(name, pin):
    path = PREP.parent / "corpora/librispeech" / name
    if digest(path) != pin:
        raise ValueError("training archive changed")
    transcripts, items = {}, []
    with tarfile.open(path, "r|gz", bufsize=262144) as tar:
        for record in tar:
            if not record.isfile():
                continue
            if record.name.endswith(".trans.txt"):
                with tar.extractfile(record) as f:
                    for line in f:
                        key, words = line.decode().strip().split(" ", 1)
                        transcripts[key] = words
            if not record.name.endswith(".flac"):
                continue
            with tar.extractfile(record) as f:
                h = f.read(26)
            stream = int.from_bytes(h[18:26], "big")
            if h[:4] != b"fLaC" or h[4] & 127 or stream >> 36 != (16000 << 8 | 15):
                raise ValueError("invalid format")
            n = stream & ((1 << 36) - 1)
            key = Path(record.name)
            if not items or items[-1][0] != key.parent or items[-1][1] + n > 960000:
                items.append([key.parent, 0, []])
            items[-1][1] += n
            items[-1][2].append(key.stem)
    print(name, len(items))
    result = []
    for folder, n, keys in items:
        text = " ".join(transcripts[k] for k in keys)
        match = re.findall(r"\b(?:NABU|NABOO|NA BOO|OK(?:AY)? N[AE]B\w*)\b", text)
        result.append((sha(("reader/" + folder.parent.name).encode()), n, match))
    return result


def main():
    rights = json.loads(
        checked(
            BASE / "rights-soak.json",
            "210ab239c19217504bea0591901b96eb4c1c0f9061ffe1679202eaa07e6dd0aa",
        )
    )
    files = next(x["files"] for x in rights["round2_sources"] if x["id"] == "librispeech")
    pins = {f["name"]: f["sha256"] for f in files}
    names = ["train-clean-100.tar.gz", "train-clean-360.tar.gz"]
    with ThreadPoolExecutor(2) as pool:
        jobs = [pool.submit(archive, name, pins[name]) for name in names]
        rows = [r for job in jobs for r in job.result()]
    items = json.loads(checked(PREP / "speech-train.json", PINS["speech-train"]))["items"]
    if [r[1] for r in rows] != [x["length"] for x in items]:
        raise ValueError("wrong boundaries")
    excluded = json.loads(checked(BASE / "speech-train-dev.json", RESERVED))
    for row in excluded:
        if rows[row["index"]][:2] != (row["group"], row["samples"]):
            raise ValueError("wrong reservation")
    ids, _ = inventory()
    audit([(i, rows[i][0]) for i in ids], excluded, [], [])
    flagged = {i: rows[i][2] for i in ids if rows[i][2]}
    write(OUT / "quarantine.json", flagged)
    print(
        "quarantine",
        len(flagged),
        sorted({word for words in flagged.values() for word in words})[:20],
    )
    write(OUT / "readers.json", {i: rows[i][0] for i in ids})
    print(
        "verified",
        len(rows),
        len(ids),
        len({rows[i][0] for i in ids}),
        digest(OUT / "readers.json"),
    )


if __name__ == "__main__":
    main()

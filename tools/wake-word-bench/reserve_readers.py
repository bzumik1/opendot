from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import sys
import tarfile

from freeze import checked, sha
from scenes import BANKS

ARCHIVES = {
    "speech-train": ("train-clean-100", "train-clean-360"),
    "speech-validate": ("dev-clean", "dev-other"),
    "speech-test": ("test-clean", "test-other"),
}
RIGHTS = "f89d86a912489ee32c2c1ad4a92c2dd9b13ac9d255362cc8c2e717147ab64bbd"


def records(path, limit, digest):
    folder, size = None, 0
    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != digest:
            raise ValueError("archive changed")
    result = []
    with tarfile.open(path, "r|gz", bufsize=65536) as archive:
        for member in archive:
            if not member.isfile() or not member.name.endswith(".flac"):
                continue
            with archive.extractfile(member) as f:
                header = f.read(26)
            stream = int.from_bytes(header[18:26], "big")
            if header[:4] != b"fLaC" or header[4] & 127 or stream >> 36 != (16000 << 8 | 15):
                raise ValueError("unexpected FLAC")
            n = stream & ((1 << 36) - 1)
            parent = Path(member.name).parent
            if size and (parent != folder or size + n > limit):
                result.append((folder.parent.name, size))
                size = 0
            folder = parent
            size += n
    result.append((folder.parent.name, size))
    print(path.name, len(result), flush=True)
    return result


def select(readers, target):
    groups = defaultdict(list)
    for row in readers:
        groups[row["group"]].append(row)
    result = []
    total = 0
    for key in sorted(groups):
        result.extend(groups[key])
        total += sum(r["samples"] for r in groups[key])
        if total >= target:
            return sorted(result, key=lambda x: x["index"])
    raise ValueError("insufficient reading")


def reserve(base, r2):
    sources = json.loads(checked(base / "rights.json", RIGHTS))["round2_sources"]
    files = next(x["files"] for x in sources if x["id"] == "librispeech")
    pins = {f["name"]: f["sha256"] for f in files}
    seen = set()
    with ThreadPoolExecutor(2) as pool:
        for bank, names in ARCHIVES.items():
            cap = 960000 if bank == "speech-train" else 9600000
            paths = [r2 / "corpora/librispeech" / (name + ".tar.gz") for name in names]
            jobs = [pool.submit(records, p, cap, pins[p.name]) for p in paths]
            data = json.loads(checked(r2 / "prepared" / (bank + ".json"), BANKS[bank]))
            rows = []
            for job in jobs:
                for reader, n in job.result():
                    i = len(rows)
                    if n != data["items"][i]["length"]:
                        raise ValueError((bank, i, n))
                    rows.append(dict(index=i, group=sha(("reader/" + reader).encode()), samples=n))
            groups = {r["group"] for r in rows}
            if groups & seen or len(rows) != len(data["items"]):
                raise ValueError("reader overlap or missing item")
            seen.update(groups)
            if bank == "speech-train":
                rows = select(rows, 30 * 57600000)
            output = json.dumps(rows, sort_keys=True) + "\n"
            (base / (bank + "-dev.json")).write_text(output)
            print(
                bank,
                len(rows),
                len({r["group"] for r in rows}),
                sum(r["samples"] for r in rows) / 57600000,
                sha(output.encode()),
            )


if __name__ == "__main__":
    reserve(Path(sys.argv[1]), Path(sys.argv[2]))

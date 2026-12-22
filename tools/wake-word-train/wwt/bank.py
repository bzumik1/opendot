# SPDX-License-Identifier: MIT OR Apache-2.0
import hashlib
import os

from .common import (
    DIGEST,
    dump_json,
    is_count,
    keys,
    load_json,
    matches,
    require,
    sha256_file,
    write_atomic,
)

SIZE_LIMIT = 2**53


class Writer:
    def __init__(self, directory, name, width):
        self.path = directory / f"{name}.bin"
        self.index = directory / f"{name}.json"
        self.width = width
        self.items = []
        self.digest = hashlib.sha256()
        self.index.unlink(missing_ok=True)
        self.file = open(self.path.with_name(self.path.name + ".part"), "wb")

    def add(self, data, **facts):
        require(len(data) % self.width == 0, "an item does not fit its bank")
        self.file.write(data)
        self.digest.update(data)
        self.items.append({"length": len(data) // self.width, **facts})

    def close(self):
        self.file.close()
        os.replace(self.file.name, self.path)
        index = {
            "schema": 1,
            "width": self.width,
            "sha256": self.digest.hexdigest(),
            "items": self.items,
        }
        write_atomic(self.index, dump_json(index))
        return {"sha256": self.digest.hexdigest(), "items": len(self.items)}


class Bank:
    def __init__(self, directory, name, check=True):
        self.path = directory / f"{name}.bin"
        index = load_json_bank(directory / f"{name}.json")
        self.width = index["width"]
        self.items = index["items"]
        self.sha256 = index["sha256"]
        self.starts = [0]
        for item in self.items:
            self.starts.append(self.starts[-1] + item["length"])
        require(
            self.path.stat().st_size == self.starts[-1] * self.width,
            f"{self.path.name} does not fit its index",
        )
        if check:
            require(
                sha256_file(self.path) == self.sha256,
                f"{self.path.name} does not have its SHA-256",
            )
        self.file = open(self.path, "rb")

    def __len__(self):
        return len(self.items)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        self.file.close()

    def read(self, index):
        self.file.seek(self.starts[index] * self.width)
        return self.file.read(self.items[index]["length"] * self.width)


def load_json_bank(path):
    index = load_json(path, 256 * 1024 * 1024)
    keys(index, ("schema", "width", "sha256", "items"), (), path.name)
    require(index["schema"] == 1, f"{path.name} has another schema")
    require(is_count(index["width"], 1, 4096), f"{path.name} has a wrong width")
    require(matches(DIGEST, index["sha256"]), f"{path.name} has no SHA-256")
    require(isinstance(index["items"], list), f"{path.name} has no items")
    for item in index["items"]:
        require(
            isinstance(item, dict) and is_count(item.get("length"), 0, SIZE_LIMIT),
            f"{path.name} has an item without a length",
        )
    return index

# SPDX-License-Identifier: MIT OR Apache-2.0
import time

from inputs import OUT
from readers import main as readers
from trial import trial


if __name__ == "__main__":
    start = time.monotonic()
    if not (OUT / "readers.json").exists():
        readers()
    if time.monotonic() - start < 850:
        trial(start)

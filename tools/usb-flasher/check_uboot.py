#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import hashlib
from pathlib import Path
import struct
import subprocess
import sys

SIZE = 4 * 258048
PROPERTY = "anti-rollback-version"
WANTED = "0 0 0 2"
CONFIGURATIONS = "/configurations"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def fdtget(path, *arguments):
    return subprocess.run(["fdtget", *arguments[:-1], path, *arguments[-1]], check=True, text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout


def check(path):
    data = path.read_bytes()
    require(len(data) == SIZE, f"{len(data)} bytes instead of {SIZE}")
    magic, total = struct.unpack_from(">II", data)
    require(magic == 0xD00DFEED, "not a FIT")
    require(total <= SIZE, f"cut, its FIT has {total} bytes")
    require(not data[total:].strip(b"\0"), "data behind the FIT")
    end = sum(struct.unpack_from(">I", data, offset)[0] for offset in (8, 36))
    require(end <= total and data[end - 4:end] == bytes((0, 0, 0, 9)), "damaged FIT structure")
    declared, nodes = set(), ["/"]
    while nodes:
        node = nodes.pop()
        nodes += [node.rstrip("/") + "/" + child for child in fdtget(path, "-l", [node]).splitlines()]
        names = fdtget(path, "-p", [node]).splitlines()
        require(names.count(PROPERTY) <= 1, f"{node} has {PROPERTY} more than once")
        if PROPERTY in names:
            value = fdtget(path, "-t", "bx", [node, PROPERTY]).strip()
            require(value == WANTED, f"{PROPERTY} in {node} has the bytes {value}, only {WANTED} may ever be written")
            declared.add(node)
    configurations = fdtget(path, "-l", [CONFIGURATIONS]).splitlines()
    require("conf-1" in configurations, "no configuration conf-1")
    for name in configurations:
        require(f"{CONFIGURATIONS}/{name}" in declared, f"no {PROPERTY} in {CONFIGURATIONS}/{name}")
    return hashlib.sha256(data).hexdigest()


def main():
    if len(sys.argv) < 2:
        sys.exit(f"usage: {sys.argv[0]} CONTAINER...")
    for name in sys.argv[1:]:
        try:
            print(f"{check(Path(name))}  {name}: {SIZE} bytes, {PROPERTY} 2 in every configuration")
        except (OSError, ValueError, struct.error, subprocess.CalledProcessError) as error:
            sys.exit(f"check_uboot: REFUSED: {name}: {getattr(error, 'stderr', None) or error}")


if __name__ == "__main__":
    main()

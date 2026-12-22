#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
import hashlib
import os
import struct
import sys
import zlib

LEB = 258048
MAGIC = 0x5242444F
BOOTABLE = {"a": 1, "b": 2}
FALLBACK_ALLOWED = 4
MAX_FAIL = 3
SEQ_LAST = 0xFFFFFFFE


def build_id(data):
    if data[:4] != b"hsqs" or len(data) < 96:
        raise ValueError("not a SquashFS")
    used = (struct.unpack_from("<Q", data, 40)[0] + 4095) // 4096 * 4096
    if not 0 < used <= len(data):
        raise ValueError("the SquashFS is shorter than its superblock says")
    if data[used:].strip(b"\xff"):
        raise ValueError("there is other data behind the SquashFS")
    return hashlib.sha256(data[:used]).digest()[:8]


def record(seq, active, bootable, builds):
    if not 1 <= seq <= SEQ_LAST:
        raise ValueError("the sequence is out of range")
    if active not in bootable:
        raise ValueError("the active slot must be bootable")
    if set(builds) != set(bootable):
        raise ValueError("give a system for every bootable slot and for no other")
    flags = FALLBACK_ALLOWED | sum(BOOTABLE[slot] for slot in bootable)
    empty = bytes(8)
    body = struct.pack(
        "<IHHIBBBxQ8s8s20x", MAGIC, 1, 64, seq, "ab".index(active), flags,
        MAX_FAIL, 0, builds.get("a", empty), builds.get("b", empty))
    return body + struct.pack("<I", zlib.crc32(body))


def image(copy):
    return copy.ljust(LEB, b"\xff") * 2


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seq", type=int, required=True)
    parser.add_argument("--active", choices=("a", "b"), required=True)
    parser.add_argument("--system-a")
    parser.add_argument("--system-b")
    parser.add_argument("out")
    args = parser.parse_args()
    builds = {}
    try:
        for slot, path in (("a", args.system_a), ("b", args.system_b)):
            if path:
                with open(path, "rb") as file:
                    builds[slot] = build_id(file.read())
        data = image(record(args.seq, args.active, "".join(sorted(builds)), builds))
        fd = os.open(args.out, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "wb") as file:
            file.write(data)
    except (OSError, ValueError) as error:
        sys.exit(f"make_record: {error}")
    print(f"sequence {args.seq}, active {args.active}, bootable {''.join(sorted(builds))}")
    for slot in sorted(builds):
        print(f"build {slot} {builds[slot].hex()}")
    print(f"{hashlib.sha256(data).hexdigest()}  {args.out}")


if __name__ == "__main__":
    main()

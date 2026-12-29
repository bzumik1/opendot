#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import hashlib
import re
from pathlib import Path
import struct
import subprocess
import sys
import zlib

SIZE = 4 * 258048
PROPERTY = "anti-rollback-version"
WANTED = "0 0 0 2"
CONFIGURATIONS = "/configurations"
KERNEL = "/images/kernel-1"
LOAD = 0x44E00000
STAMP = b"OpenDot U-Boot 1"
LIMIT = 921600
NODE_LIMIT = 32
KINDS = (b"sha256\0", b"sha1\0", b"crc32\0")
SHAPE = {
    "/": {"timestamp", "description", "#address-cells"},
    "/images": set(),
    KERNEL: {"description", "data", "type", "arch", "os", "compression", "load", "entry"},
    CONFIGURATIONS: {"default"},
    f"{CONFIGURATIONS}/conf-1": {"description", "kernel", PROPERTY},
}
VALUES = {
    (CONFIGURATIONS, "default"): b"conf-1\0", (f"{CONFIGURATIONS}/conf-1", "kernel"): b"kernel-1\0",
    (KERNEL, "arch"): b"arm64\0", (KERNEL, "compression"): b"none\0",
    (KERNEL, "load"): struct.pack(">I", LOAD), (KERNEL, "entry"): struct.pack(">I", LOAD),
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def fdtget(path, *arguments, text=True):
    return subprocess.run(["fdtget", *arguments[:-1], path, *arguments[-1]], check=True, text=text,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout


def raw(path, node, name):
    return fdtget(path, "-t", "r", [node, name], text=False).removesuffix(b"\n")


def digest(kind, data):
    return struct.pack(">I", zlib.crc32(data)) if kind == "crc32" else hashlib.new(kind, data).digest()


def hashes(path, tree):
    values = []
    for node, names in sorted(tree.items()):
        parent, _, name = node.rpartition("/")
        if not name.startswith("hash") or not parent.startswith("/images/"):
            continue
        require({"algo", "value"} <= names, f"{node} is not complete")
        kind = raw(path, node, "algo").rstrip(b"\0").decode()
        require(kind in ("sha256", "sha1", "md5", "crc32"), f"{node} uses {kind}")
        value = raw(path, node, "value")
        require(value == digest(kind, raw(path, parent, "data")), f"damaged, {node} is wrong")
        values.append(value)
    return values


def stamp(path, data, tree, values):
    places = [match.start() for match in re.finditer(re.escape(STAMP), data)]
    if not places:
        return None
    require(len(places) == 1, "more than one slot stamp")
    for node, names in tree.items():
        wanted = {"algo", "value"} if re.fullmatch(f"{KERNEL}/hash[^/]*", node) else SHAPE.get(node)
        require(wanted is not None, f"slot stamp and the foreign node {node}")
        require(names <= wanted, f"slot stamp and foreign properties in {node}")
        require(node in SHAPE or raw(path, node, "algo") in KINDS, f"slot stamp and another kind of hash in {node}")
    for (node, name), value in VALUES.items():
        require(name in tree.get(node, ()) and raw(path, node, name) == value, f"slot stamp and a wrong {name} in {node}")
    require(values, "slot stamp and no hash of the loader")
    payload = raw(path, KERNEL, "data")
    start = data.index(payload)
    at = places[0] - start
    require(0 <= at <= len(payload) - 64, "slot stamp outside the loader")
    require(len(payload) <= LIMIT, f"loader of {len(payload)} bytes")
    require(payload[56:60] == b"ARM\x64" and payload[64:72] == struct.pack("<Q", LOAD), "loader without its ARM64 header")
    branch, = struct.unpack_from("<I", payload)
    require(branch >> 24 == 0x14 and 72 <= (branch & 0xFFFFFF) * 4 < len(payload), "loader without its entry branch")
    sequence, slot, label, number = struct.unpack("<I1s11s32s", payload[at + 16:at + 64])
    require(sequence, "slot stamp without a sequence")
    require(slot in (b"a", b"b"), "slot stamp without a slot")
    require(re.fullmatch(rb"[A-Za-z0-9._-]+\0*", label), "slot stamp with a damaged label")
    require(number == hashlib.sha256(payload[:at + 32] + bytes(32) + payload[at + 64:]).digest(), "slot stamp with a wrong id")
    ranges = [(places[0] + 20, 1), (places[0] + 32, 32)]
    ranges += [(data.index(value, start + len(payload)), len(value)) for value in values]
    return slot.decode(), sequence, label.rstrip(b"\0").decode(), number.hex(), ranges


def check(path):
    data = path.read_bytes()
    require(len(data) == SIZE, f"{len(data)} bytes instead of {SIZE}")
    magic, total = struct.unpack_from(">II", data)
    require(magic == 0xD00DFEED, "not a FIT")
    require(total <= SIZE, f"cut, its FIT has {total} bytes")
    require(not data[total:].strip(b"\0"), "data behind the FIT")
    end = sum(struct.unpack_from(">I", data, offset)[0] for offset in (8, 36))
    require(end <= total and data[end - 4:end] == bytes((0, 0, 0, 9)), "damaged FIT structure")
    declared, nodes, tree = set(), ["/"], {}
    while nodes:
        node = nodes.pop()
        nodes += [node.rstrip("/") + "/" + child for child in fdtget(path, "-l", [node]).splitlines()]
        require(len(tree) + len(nodes) < NODE_LIMIT, f"more than {NODE_LIMIT} nodes")
        require("@" not in node, f"{node} has a unit address")
        names = fdtget(path, "-p", [node]).splitlines()
        require(node not in tree, f"{node} is there twice")
        tree[node] = set(names)
        require(names.count(PROPERTY) <= 1, f"{node} has {PROPERTY} more than once")
        require(len(names) == len(tree[node]), f"{node} has a property twice")
        if PROPERTY in names:
            value = fdtget(path, "-t", "bx", [node, PROPERTY]).strip()
            require(value == WANTED, f"{PROPERTY} in {node} has the bytes {value}, only {WANTED} may ever be written")
            declared.add(node)
    configurations = fdtget(path, "-l", [CONFIGURATIONS]).splitlines()
    require("conf-1" in configurations, "no configuration conf-1")
    for name in configurations:
        require(f"{CONFIGURATIONS}/{name}" in declared, f"no {PROPERTY} in {CONFIGURATIONS}/{name}")
    return data, stamp(path, data, tree, hashes(path, tree))


def masked(data, ranges):
    copy = bytearray(data)
    for start, length in ranges:
        copy[start:start + length] = bytes(length)
    return copy


def check_pair(first, second):
    halves = [check(path) for path in (first, second)]
    for (_, found), slot in zip(halves, "ab"):
        require(found, f"no slot stamp for slot {slot}")
        require(found[0] == slot, f"stamped for slot {found[0]}, not for slot {slot}")
    for path in (first, second):
        require(raw(path, KERNEL, "os") == b"linux\0", f"{path} names another os than linux")
    (one, (_, sequence, label, _, ranges)), (two, other) = halves
    require(other[1:3] == (sequence, label) and other[4] == ranges, "two different builds")
    require(masked(one, ranges) == masked(two, ranges), "the loaders differ in more than the slot, the id and the hashes")
    return f"one build {label} with sequence {sequence} for both slots"


def describe(path):
    data, found = check(path)
    mark = f"slot {found[0]}, build {found[2]}, sequence {found[1]}" if found else "no slot stamp"
    return f"{hashlib.sha256(data).hexdigest()}  {path}: {SIZE} bytes, {PROPERTY} 2 in every configuration, {mark}"


def main():
    if len(sys.argv) < 2:
        sys.exit(f"usage: {sys.argv[0]} CONTAINER... | --pair UBOOT_A UBOOT_B")
    pair = sys.argv[1] == "--pair"
    names = sys.argv[1 + pair:]
    if pair and len(names) != 2:
        sys.exit("check_uboot: --pair needs two containers")
    for name in names:
        try:
            print(describe(Path(name)))
            if pair and name is names[-1]:
                print(check_pair(*map(Path, names)))
        except (OSError, ValueError, struct.error, subprocess.CalledProcessError) as error:
            sys.exit(f"check_uboot: REFUSED: {name}: {getattr(error, 'stderr', None) or error}")


if __name__ == "__main__":
    main()

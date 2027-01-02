#!/usr/bin/env python3
import contextlib
import hashlib
import importlib.util
import io
import json
import os
import pty
import re
import select
import shutil
import signal
import stat
import struct
import subprocess
import sys
import termios
import threading
import time
import tty
import uuid
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
PLAN = HERE.parent / "shared" / "plan.json"
OFFERED = json.loads((HERE.parent / "shared" / "echo-commands.json").read_text())
PROMPT = b"~ # "
LEB = 258048
PEB = 262144
PAGE = 4096
OOB = 256
SIZES = {
    "uboot_a": 4, "uboot_b": 4, "tee1": 1, "tee2": 1, "idme_nand": 1, "persist": 2, "misc": 1, "boot_a": 2,
    "boot_b": 2, "system_a": 3, "system_b": 3, "cache": 3, "userdata": 2, "mcupm_a": 1, "mcupm_b": 1, "scp_a": 1, "scp_b": 1,
}
VERSIONS = ("0.9.1-a", "0.9.2-b")
OTA = ["approver.pub", "control.pub", "controller.pub", "device.seed", "install.pub"]
TOOLS = ["busybox", "nanddump", "opendot-flash", "reboot_arg", "ubiattach", "ubidetach", "ubiupdatevol"]


def sha(data):
    return hashlib.sha256(data).hexdigest()


def noise(seed, length):
    out = b""
    counter = 0
    while len(out) < length:
        out += hashlib.sha256(f"{seed}/{counter}".encode()).digest()
        counter += 1
    return out[:length]


STAMP = b"OpenDot U-Boot 1"
STAMP_AT = 4096
LOAD = 0x44E00000
LOADER_LIMIT = 921600
VERSION = "anti-rollback-version"
SHAPE = {
    "/": {"timestamp", "description", "#address-cells"},
    "/images": set(),
    "/images/kernel-1": {"description", "data", "type", "arch", "os", "compression", "load", "entry"},
    "/configurations": {"default"},
    "/configurations/conf-1": {"description", "kernel", VERSION},
}
VALUES = {
    ("/configurations", "default"): b"conf-1\0", ("/configurations/conf-1", "kernel"): b"kernel-1\0",
    ("/images/kernel-1", "arch"): b"arm64\0", ("/images/kernel-1", "compression"): b"none\0",
    ("/images/kernel-1", "load"): struct.pack(">I", LOAD), ("/images/kernel-1", "entry"): struct.pack(">I", LOAD),
}


def tree(root):
    strings = bytearray()

    def node(name, properties, inside):
        out = struct.pack(">I", 1) + name.encode() + b"\0"
        out += b"\0" * (-len(out) % 4)
        for key, value in properties:
            out += struct.pack(">III", 3, len(value), len(strings)) + value + b"\0" * (-len(value) % 4)
            strings.extend(key.encode() + b"\0")
        for child in inside:
            out += node(*child)
        return out + struct.pack(">I", 2)

    block = node(*root) + struct.pack(">I", 9)
    start = 56
    size = start + len(block) + len(strings)
    whole = size + -size % 4
    header = struct.pack(">10I", 0xD00DFEED, whole, start, start + len(block), 40, 17, 16, 0, len(strings), len(block))
    return (header + b"\0" * 16 + block + bytes(strings)).ljust(whole, b"\0")


def fdt(body, children=()):
    return tree(("", [("data", body)], children))


def container(seed, version):
    chosen = [("conf-1", [(VERSION, struct.pack(">I", version))], [])]
    return fdt(noise(seed, 900000), [("configurations", [], chosen)]).ljust(4 * LEB, b"\0")


def digest(kind, data):
    return struct.pack(">I", zlib.crc32(data)) if kind == "crc32" else hashlib.new(kind, data).digest()


def loader(seed, slot, sequence=7, label=b"1.0.0", change=b"", number=None, magic=b"ARM\x64", branch=0x14000400, length=700004):
    data = bytearray(noise(seed, length))
    data[:4] = struct.pack("<I", branch)
    data[56:60] = magic
    data[64:72] = struct.pack("<Q", LOAD)
    data[STAMP_AT:STAMP_AT + 64] = struct.pack("<16sI", STAMP, sequence) + slot + label.ljust(11, b"\0") + bytes(32)
    if change:
        data[8192:8192 + len(change)] = change
    data[STAMP_AT + 32:STAMP_AT + 64] = number or hashlib.sha256(data).digest()
    return bytes(data)


def packed(data, image=(), nodes=(), hashes=("sha256",), spoilt=(), chosen=(), more=(), root=(), load=LOAD, version=2, title=b"fixture\0", system=b"linux\0"):
    number = struct.pack(">I", load)
    values = [("description", b"U-Boot\0"), ("data", data), ("type", b"kernel\0"), ("arch", b"arm64\0"), ("os", system),
              ("compression", b"none\0"), ("load", number), ("entry", number), *image]
    checks = [(f"hash-{index + 1}", [("value", digest(kind, data + (b"x" if kind in spoilt else b""))), ("algo", kind.encode() + b"\0")], [])
              for index, kind in enumerate(hashes)]
    one = ("conf-1", [("description", b"one\0"), ("kernel", b"kernel-1\0"), (VERSION, struct.pack(">I", version)), *chosen], [])
    return tree(("", [("timestamp", bytes(4)), ("description", title), *root], [
        ("images", [], [("kernel-1", values, [*checks, *nodes])]),
        ("configurations", [("default", b"conf-1\0")], [one, *more]),
    ])).ljust(4 * LEB, b"\0")


def half(seed, slot, sequence=7, label=b"1.0.0", **shape):
    return packed(loader(seed, slot, sequence, label), **shape)


REASONS = {
    "version": "anti-rollback version 2", "slot": "no slot", "slot-zero": "no slot", "sequence": "no sequence", "label": "a damaged label",
    "label-empty": "a damaged label", "label-sign": "a damaged label", "id": "the id does not belong to the loader",
    "twice": "it is there more than once", "empty": "no sequence", "hash": "a hash in it is wrong", "hash-second": "a hash in it is wrong",
    "changed": "a hash in it is wrong", "no-hash": "no hash of the loader", "md5": "another kind of hash",
    "outside": "it is outside the loader", "beside": "it is there more than once", "second": "a foreign part", "tree": "a foreign property",
    "offset": "a foreign property", "in-image": "a foreign property", "nested": "a foreign part",
    "same-node": "a part of it is there twice", "same-property": "a property of it is there twice", "load": "a wrong property",
    "image": "the loader is not an ARM64 image", "branch-none": "does not begin with a branch",
    "branch-near": "does not begin with a branch", "branch-far": "does not begin with a branch",
    "branch-back": "does not begin with a branch", "long": "the loader is too long", "plain-hash": "a hash in it is wrong",
    "plain-half-hash": "a hash in it is not complete", "plain-kind": "a hash of an unknown kind",
    "plain-deep": "a hash in it is wrong", "plain-data": "a property of it is there twice", "plain-end": "damaged", "plain-behind": "damaged", "plain-short": "must have exactly",
}


def kit_fixtures(kit):
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("make_fixtures", Path(kit) / "lab" / "make_fixtures.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    named = lambda found: {f"kit-{name}": data for name, data in found.items()}
    good = named(module.pairs()) | {"kit-new": module.packed(module.container("uboot-new"))}
    return good, named(module.stamped() | module.containers())


def fixtures(target, kit=None):
    target = Path(target)
    target.mkdir(parents=True)
    two = struct.pack(">I", 2)
    right = half("pair", b"a")
    inner = [("value", digest("sha256", loader("pair", b"a"))), ("algo", b"sha256\0")]
    good = {
        "pair-a": right, "pair-b": half("pair", b"b"),
        "three-a": half("three", b"a", 4, b"0123456789a", hashes=("sha256", "sha1", "crc32")),
        "three-b": half("three", b"b", 4, b"0123456789a", hashes=("sha256", "sha1", "crc32")),
        "installed-a": half("installed", b"a", system=b"u-boot\0"), "installed-b": half("installed", b"b", system=b"u-boot\0"),
        "plain": packed(noise("plain", 700004), hashes=("sha256", "sha1", "md5", "crc32")),
        "plain-bare": packed(noise("plain", 700004), hashes=()),
        "other-b": half("other", b"b"), "later-b": half("pair", b"b", 8), "label-b": half("pair", b"b", label=b"1.0.1"),
        "hashes-b": half("pair", b"b", hashes=("sha256", "crc32")), "time-b": half("pair", b"b", root=[("#address-cells", bytes(4))]),
    }
    branch = lambda value: packed(loader("pair", b"a", branch=value))
    changed = bytearray(right)
    changed[changed.index(STAMP) - 1] ^= 1
    ending = struct.unpack_from(">I", right, 36)[0]
    bad = {
        "version": half("pair", b"a", version=3), "slot": half("pair", b"c"), "slot-zero": half("pair", b"\0"), "sequence": half("pair", b"a", 0),
        "label": half("pair", b"a", label=b"1.0\0x"), "label-empty": half("pair", b"a", label=b""), "label-sign": half("pair", b"a", label=b"1/0"),
        "id": packed(loader("pair", b"a", number=noise("id", 32))), "twice": packed(loader("pair", b"a", change=STAMP)),
        "empty": packed(loader("pair", b"\0", 0, b"", number=bytes(32))),
        "hash": half("pair", b"a", spoilt=("sha256",)), "hash-second": half("pair", b"a", hashes=("sha256", "crc32"), spoilt=("crc32",)),
        "changed": bytes(changed), "no-hash": half("pair", b"a", hashes=()), "md5": half("pair", b"a", hashes=("sha256", "md5")),
        "outside": packed(loader("pair", b"a").replace(STAMP, bytes(16)), title=STAMP),
        "beside": packed(loader("pair", b"a"), title=STAMP),
        "second": half("pair", b"a", more=[("conf-2", [(VERSION, two)], [])]), "tree": half("pair", b"a", chosen=[("fdt", b"fdt-1\0")]),
        "offset": half("pair", b"a", image=[("data-offset", bytes(4))]), "in-image": half("pair", b"a", image=[(VERSION, two)]),
        "nested": half("pair", b"a", nodes=[("hash-9", inner, [("inner", [], [])])]), "same-node": half("pair", b"a", nodes=[("hash-1", inner, [])]),
        "same-property": half("pair", b"a", image=[("description", b"other\0")]), "load": half("pair", b"a", load=LOAD + 4),
        "image": packed(loader("pair", b"a", magic=b"ARMx")), "branch-none": branch(0xD503201F), "branch-near": branch(0x14000011),
        "branch-far": branch(0x14000000 | 700004 // 4), "branch-back": branch(0x17FFFFFF),
        "long": packed(loader("pair", b"a", length=LOADER_LIMIT + 4)),
        "plain-hash": packed(noise("plain", 700004), hashes=("md5",), spoilt=("md5",)),
        "plain-half-hash": packed(noise("plain", 700004), nodes=[("hash-9", inner[:1], [])]),
        "plain-kind": packed(noise("plain", 700004), nodes=[("hash-9", [("value", bytes(64)), ("algo", b"sha512\0")], [])]),
        "plain-deep": packed(noise("plain", 700004), nodes=[("part", [("data", b"part")], [("hash-1", inner, [])])]),
        "plain-data": packed(noise("plain", 700004), image=[("data", b"other")]),
        "plain-end": right[:36] + struct.pack(">I", ending - 4) + right[40:], "plain-behind": right[:-1] + b"x", "plain-short": right[:-4],
    }
    reasons = {name: REASONS[name] for name in bad}
    extra = []
    if kit:
        theirs, refused = kit_fixtures(kit)
        good, bad, reasons = good | theirs, bad | refused, reasons | dict.fromkeys(refused, "")
        extra = [["kit-pair-a", "kit-pair-b", True], ["kit-older-a", "kit-older-b", True]]
        extra += [["kit-pair-a", f"kit-{name}", False] for name in ("pair-a", "older-b", "other-b", "later-b", "label-b", "new")]
    for name, data in (good | bad).items():
        (target / name).write_bytes(data)
    pairs = [["pair-a", "pair-b", True], ["three-a", "three-b", True], ["installed-a", "installed-b", True]]
    pairs += [["pair-a", name, False] for name in ("pair-a", "three-b", "other-b", "later-b", "label-b", "hashes-b", "time-b", "plain")]
    pairs += [["pair-b", "pair-a", False], ["pair-b", "pair-b", False], ["plain", "pair-b", False], ["plain", "plain", False]]
    (target / "index.json").write_text(json.dumps({"good": sorted(good), "bad": reasons, "pairs": pairs + extra}))


def fdt_header(path, data):
    if len(data) < 40 or data[:4] != bytes.fromhex("d00dfeed"):
        die(f"{path} is not a FIT")
    total, start, names, _, version, _, _, names_size, size = struct.unpack(">9I", data[4:40])
    if version != 17:
        die(f"{path} is a FIT of version {version}, not 17")
    if total > len(data):
        die(f"{path} is cut, its FIT has {total} bytes")
    if start < 40 or start % 4 or start + size > total or names < 40 or names + names_size > total:
        die(f"{path} has a damaged FIT header")
    return total, start, start + size, names, names + names_size


class Container:
    def __init__(self, path, data):
        self.path, self.data = path, data
        self.nodes, self.facts, self.ranges = [], [], []
        self.loader, self.stamp = (0, b""), None
        self.walk()
        self.read_stamp()

    def bad(self, line):
        die(f"{self.path} {line}")

    def walk(self):
        path, data = self.path, self.data
        total, at, end, names, names_end = fdt_header(path, data)
        if data[total:].strip(b"\0"):
            self.bad("has data behind its FIT")
        tree, declared, found, closed, body, kind, value = [], False, False, False, None, b"", None
        for _ in range(500):
            if at + 4 > end:
                break
            token = struct.unpack(">I", data[at:at + 4])[0]
            here = "/" + "/".join(tree[1:])
            if token == 1:
                name = data[at + 4:data.index(b"\0", at + 4)].decode("latin-1")
                if len(name) >= 64:
                    self.bad("has a node name of 64 characters or more")
                tree.append(name)
                self.nodes.append("/" + "/".join(tree[1:]))
                at += 4 + (len(name) + 4) // 4 * 4
                closed = False
                if len(tree) == 3:
                    declared, body = False, None
                if len(tree) == 4:
                    kind, value = b"", None
            elif token == 2:
                if len(tree) == 3 and tree[1] == "configurations":
                    if not declared:
                        self.bad(f"has no anti-rollback-version in {here}")
                    found = found or tree[2] == "conf-1"
                if len(tree) == 4 and tree[1] == "images" and tree[3].startswith("hash"):
                    self.check_hash(here, body, kind, value)
                tree.pop()
                closed = True
                at += 4
                if not tree:
                    if data[at:at + 4] != struct.pack(">I", 9) or at + 4 > end:
                        break
                    if not found:
                        self.bad("has no /configurations/conf-1 with an anti-rollback-version")
                    return
            elif token == 3:
                size, name = struct.unpack(">II", data[at + 4:at + 12])
                if not tree or closed or at + 12 + size > end or names + name >= names_end:
                    self.bad("has a damaged FIT property")
                key = data[names + name:data.index(b"\0", names + name)].decode("latin-1")
                field = data[at + 12:at + 12 + size]
                self.facts.append((here, key, field))
                if len(tree) == 3 and tree[1] == "images" and key == "data":
                    if body is not None:
                        self.bad(f"has two data properties in {here}")
                    body = field
                    if here == "/images/kernel-1":
                        self.loader = (at + 12, field)
                if len(tree) == 4 and tree[1] == "images":
                    if key == "algo":
                        kind = field
                    if key == "value":
                        value = (at + 12, field)
                if key == VERSION:
                    if size != 4:
                        self.bad(f"has an anti-rollback-version of {size} bytes in {here}")
                    if field != struct.pack(">I", 2):
                        self.bad(f"declares anti-rollback-version {int.from_bytes(field, 'big')} in {here}, only 2 may ever be written")
                    declared = declared or len(tree) == 3
                at += 12 + (size + 3) // 4 * 4
            elif token == 4:
                at += 4
            else:
                break
        self.bad("has a damaged FIT structure")

    def check_hash(self, here, body, kind, value):
        if body is None or value is None:
            self.bad(f"has an incomplete hash in {here}")
        if kind not in (b"sha256\0", b"sha1\0", b"md5\0", b"crc32\0"):
            self.bad(f"has a hash of the kind '{kind[:-1].decode('latin-1')}' that is not checked")
        if value[1] != digest(kind[:-1].decode(), body):
            self.bad(f"is damaged, {here} is wrong")
        self.ranges.append((value[0], len(value[1])))

    def check_shape(self):
        if not self.ranges:
            self.bad("has a slot stamp, but it has no hash of its loader")
        for index, node in enumerate(self.nodes):
            if node in self.nodes[:index]:
                self.bad(f"has a slot stamp and {node} twice")
            if node not in SHAPE and not re.fullmatch("/images/kernel-1/hash[^/]*", node):
                self.bad(f"has a slot stamp and the foreign node {node}")
        seen = {}
        for node, key, field in self.facts:
            if (node, key) in seen:
                self.bad(f"has a slot stamp and {node}:{key} twice")
            seen[node, key] = field
            if key not in SHAPE.get(node, {"algo", "value"}):
                self.bad(f"has a slot stamp and the foreign property {node}:{key}")
            if key == "algo" and field == b"md5\0":
                self.bad("has a slot stamp and a hash that is not sha256, sha1 or crc32")
        if any(seen.get(place) != wanted for place, wanted in VALUES.items()):
            self.bad("has a slot stamp, but not the properties of an OpenDot loader")
        body = self.loader[1]
        if len(body) > LOADER_LIMIT:
            self.bad(f"has a loader of {len(body)} bytes, the limit is {LOADER_LIMIT}")
        if body[56:60] != b"ARM\x64" or body[64:72] != struct.pack("<Q", LOAD):
            self.bad("has a slot stamp, but its loader is not an ARM64 image for 0x44e00000")
        branch = struct.unpack("<I", body[:4])[0]
        if branch >> 24 != 0x14 or not 72 <= (branch & 0xFFFFFF) * 4 < len(body):
            self.bad("has a slot stamp, but its loader does not begin with a branch into itself")

    def read_stamp(self):
        places = [match.start() for match in re.finditer(re.escape(STAMP), self.data)]
        if not places:
            return
        self.check_shape()
        if len(places) > 1:
            self.bad("has more than one slot stamp")
        start, body = self.loader
        at = places[0] - start
        if at < 0 or at + 64 > len(body):
            self.bad("has a slot stamp outside its loader")
        sequence, slot, label, number = struct.unpack("<I1s11s32s", body[at + 16:at + 64])
        if slot not in (b"a", b"b"):
            self.bad("has a slot stamp without a slot")
        if not re.fullmatch(rb"[A-Za-z0-9._-]+\0*", label):
            self.bad("has a slot stamp with a damaged label")
        if not sequence:
            self.bad("has a slot stamp without a sequence")
        if number != hashlib.sha256(body[:at + 32] + bytes(32) + body[at + 64:]).digest():
            self.bad("has a slot stamp whose id does not belong to this loader")
        build = f"sequence {sequence} label {label.rstrip(bytes(1)).decode()}"
        ranges = [(places[0] + 20, 1), (places[0] + 32, 32), *self.ranges]
        masked = bytearray(self.data)
        for offset, length in ranges:
            masked[offset:offset + length] = bytes(length)
        self.stamp = {"slot": slot.decode(), "build": build, "id": number.hex(), "ranges": ranges, "masked": bytes(masked)}


def check_loader(path, data, slot):
    found = Container(path, data)
    say(f"container: anti-rollback-version 2 in every configuration, {'every hash is right' if found.ranges else 'it has no hash of its loader'}")
    if not found.stamp:
        say("loader: no slot stamp")
        return None
    if found.stamp["slot"] != slot:
        die(f"{path} is stamped for slot {found.stamp['slot']}, not for slot {slot}")
    say(f"loader: slot {slot}, {found.stamp['build']}, id {found.stamp['id']}")
    return found.stamp


def same_build(first, one, second, other):
    halves = []
    for path, data, slot in ((first, one, "a"), (second, other, "b")):
        halves.append(check_loader(path, data, slot))
        if not halves[-1]:
            die(f"{path} has no slot stamp")
    if halves[0]["build"] != halves[1]["build"]:
        die(f"the two loaders are different builds, {halves[0]['build']} and {halves[1]['build']}")
    if any(halves[0][key] != halves[1][key] for key in ("ranges", "masked")):
        die("the two loaders differ in more than the slot, the id and the hashes")
    say(f"pair: one build for both slots, {halves[0]['build']}")


def quiet(check, *args):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            check(*args)
        except SystemExit:
            return err.getvalue().strip().split("REFUSED: ")[-1]
    return None


def choice(a, b, magic=b"\0ABB"):
    data = bytearray(noise("misc", LEB // 2))
    data[:32] = bytes(32)
    data[0x360:0x368] = magic + bytes([1, a, b, 0])
    return bytes(data).ljust(LEB, b"\xff")


def squashfs(seed, length):
    body = bytearray(noise(seed, length))
    body[0:4] = b"hsqs"
    struct.pack_into("<Q", body, 40, length)
    return bytes(body).ljust((length + 4095) // 4096 * 4096, b"\0")


def record(seq, active, flags, build_a, build_b):
    head = struct.pack("<IHHIBBBxQ8s8s20x", 0x5242444F, 1, 64, seq, active, flags, 3, 0, build_a, build_b)
    leb = (head + struct.pack("<I", zlib.crc32(head))).ljust(LEB, b"\xff")
    return leb + leb


def parse_record(data):
    head = data[:64]
    if len(head) < 64 or struct.unpack("<IHH", head[:8]) != (0x5242444F, 1, 64):
        return None
    if struct.unpack("<I", head[60:])[0] != zlib.crc32(head[:60]):
        return None
    seq, active, flags, fails = struct.unpack("<IBBB", head[8:15])
    if active > 1 or not flags >> active & 1 or not 1 <= fails <= 7 or seq in (0, 0xFFFFFFFF):
        return None
    return {
        "seq": seq, "active": "ab"[active], "flags": flags, "fails": fails, "a": head[24:32].hex(), "b": head[32:40].hex(),
        "bootable": ("a" if flags & 1 else "") + ("b" if flags & 2 else ""),
    }


def newest(data):
    copies = [parse_record(data[:64]), parse_record(data[LEB:LEB + 64])]
    valid = [copy for copy in copies if copy]
    return copies, max(valid, key=lambda copy: copy["seq"]) if valid else None


def ubi_crc(data):
    return zlib.crc32(data) ^ 0xFFFFFFFF


def ec_header(count, image):
    head = struct.pack(">4sB3xQIII32x", b"UBI#", 1, count, 2048, PAGE, image)
    return head + struct.pack(">I", ubi_crc(head))


def vid_header(volume, lnum, sqnum, copied=None, layout=False):
    size, crc = (len(copied), ubi_crc(copied)) if copied is not None else (0, 0)
    head = struct.pack(
        ">4sBBBBII4xIIII4xQ12x", b"UBI!", 1, 1, 1 if copied is not None else 0, 5 if layout else 0, volume, lnum, size, 0, 0, crc, sqnum,
    )
    return head + struct.pack(">I", ubi_crc(head))


def raw_peb(ec, vid=b"", data=b""):
    page = ec.ljust(2048, b"\xff") + vid.ljust(2048, b"\xff")
    whole = page + data.ljust(LEB, b"\xff")
    return b"".join(whole[at:at + PAGE] + b"\xff" * OOB for at in range(0, PEB, PAGE))


def volume_table(volumes, markers=()):
    out = b""
    for index in range(128):
        entry = next((item for item in volumes if item["id"] == index), None)
        name = entry["name"].encode() if entry else b""
        body = struct.pack(">IIIBBH", entry["lebs"] if entry else 0, 1 if entry else 0, 0, 1 if entry else 0, int(bool(entry) and entry["name"] in markers), len(name))
        body += name.ljust(128, b"\0") + b"\0" * 24
        out += body + struct.pack(">I", ubi_crc(body))
    return out


def ubi_image(volumes, contents):
    image = 0x51A7E001
    blocks = []
    sqnum = 100
    table = volume_table(volumes)
    for lnum in (0, 1):
        blocks.append(raw_peb(ec_header(3, image), vid_header(0x7FFFEFFF, lnum, sqnum, layout=True), table))
        sqnum += 1
    for entry in volumes:
        data = contents[entry["name"]]
        for lnum in range(entry["lebs"]):
            leb = data[lnum * LEB:(lnum + 1) * LEB]
            if not leb.strip(b"\xff"):
                continue
            blocks.append(raw_peb(ec_header(5, image), vid_header(entry["id"], lnum, sqnum), leb))
            sqnum += 1
    boot = next(item for item in volumes if item["name"] == "boot_a")
    persist = next(item for item in volumes if item["name"] == "persist")
    stale = noise("stale", LEB)
    blocks.append(raw_peb(ec_header(4, image), vid_header(boot["id"], 0, 7), stale))
    moved = contents["persist"][:LEB]
    blocks.append(raw_peb(ec_header(4, image), vid_header(persist["id"], 0, sqnum, copied=moved), moved))
    torn = bytearray(raw_peb(ec_header(4, image), vid_header(boot["id"], 0, sqnum + 1, copied=contents["boot_a"][:LEB]), stale))
    blocks.append(bytes(torn))
    blocks.append(b"\xff" * len(blocks[0]))
    blocks.append(raw_peb(ec_header(9, image)))
    blocks.append(raw_peb(ec_header(9, image)))
    order = sorted(range(len(blocks)), key=lambda index: hashlib.sha256(str(index).encode()).digest())
    return b"".join(blocks[index] for index in order)


class Sim:
    def __init__(self, base):
        self.base = Path(base).resolve()
        self.root = self.base / "root"
        self.vol = self.base / "vol"
        self.plan = json.loads((self.base / "plan.json").read_text()) if (self.base / "plan.json").exists() else None

    def lebs(self, name):
        return next(entry["lebs"] for entry in self.plan["volumes"] if entry["name"] == name)

    def number(self, name):
        return next(entry["id"] for entry in self.plan["volumes"] if entry["name"] == name)

    def torn(self, name):
        return (self.vol / f"{name}.torn").exists()

    def content(self, name):
        return None if self.torn(name) else (self.vol / name).read_bytes()

    def set_torn(self, name, torn):
        marker = self.vol / f"{name}.torn"
        if torn:
            marker.touch()
            (self.vol / name).chmod(0)
        else:
            marker.unlink(missing_ok=True)
            (self.vol / name).chmod(0o600)
        node = self.root / f"sys/class/ubi/ubi0_{self.number(name)}/upd_marker"
        if node.exists():
            node.write_text("1\n" if torn else "0\n")

    def faults(self):
        path = self.base / "faults.json"
        return json.loads(path.read_text()) if path.exists() else {}

    def take_fault(self, name):
        faults = self.faults()
        value = faults.pop(name, None)
        if value is not None:
            (self.base / "faults.json").write_text(json.dumps(faults))
        return value

    def update(self, name, data):
        (self.vol / name).chmod(0o600)
        self.set_torn(name, True)
        (self.vol / name).chmod(0o600)
        tear = self.faults().get("tear")
        if data and tear and tear["volume"] == name:
            self.take_fault("tear")
            half = data[: len(data) // 2]
            (self.vol / name).write_bytes(half.ljust(self.lebs(name) * LEB, b"\xff"))
            self.set_torn(name, True)
            self.power()
            sys.exit(1)
        stored = data
        if self.faults().get("flip") == name and data:
            self.take_fault("flip")
            stored = bytes([data[0], data[1], data[2], data[3] ^ 1]) + data[4:]
        (self.vol / name).write_bytes(stored.ljust(self.lebs(name) * LEB, b"\xff"))
        self.set_torn(name, False)

    def factory(self):
        return (self.base / "factory").exists()

    def attach(self):
        ubi = self.root / "sys/class/ubi"
        mtd = self.root / "sys/class/mtd/mtd7"
        blocks = int((mtd / "size").read_text()) // PEB
        files = {"total_eraseblocks": blocks, "bad_peb_count": 1, "mtd_num": 7, "ro_mode": 0, "eraseblock_size": LEB, "volumes_count": 17}
        (ubi / "ubi0").mkdir(parents=True)
        for name, value in files.items():
            (ubi / "ubi0" / name).write_text(f"{value}\n")
        for entry in self.plan["volumes"]:
            name = entry["name"]
            here = ubi / f"ubi0_{entry['id']}"
            here.mkdir()
            values = {
                "name": name, "reserved_ebs": entry["lebs"], "type": "dynamic", "usable_eb_size": LEB,
                "upd_marker": int(self.torn(name)), "corrupted": 0,
            }
            for key, value in values.items():
                (here / key).write_text(f"{value}\n")
            node = self.root / f"dev/ubi0_{entry['id']}"
            node.unlink(missing_ok=True)
            node.symlink_to(f"../../vol/{name}")

    def detach(self):
        shutil.rmtree(self.root / "sys/class/ubi", ignore_errors=True)
        (self.root / "sys/class/ubi").mkdir()
        for node in (self.root / "dev").glob("ubi0_*"):
            node.unlink()
        if self.factory():
            write_ubi(self)

    def attached(self):
        return (self.root / "sys/class/ubi/ubi0").is_dir()

    def end_job(self):
        try:
            job = int((self.root / "run/od1/job/pid").read_text())
            if os.getpgid(job) == os.getpgid(0):
                os.kill(job, signal.SIGKILL)
            else:
                os.killpg(job, signal.SIGKILL)
        except (OSError, ValueError):
            pass

    def power(self):
        if threading.current_thread() is threading.main_thread():
            signal.signal(signal.SIGHUP, signal.SIG_IGN)
        down = self.base / "down"
        down.touch()
        count = self.base / "generation"
        after = self.base / "generation.new"
        after.write_text(str(int(count.read_text()) + 1))
        after.replace(count)
        self.end_job()
        (self.root / "proc/sys/kernel/random/boot_id").write_text(f"{uuid.uuid4()}\n")
        self.detach()
        old = self.base / f"run.{uuid.uuid4().hex}"
        (self.root / "run").rename(old)
        (self.root / "run").mkdir()
        down.unlink()
        shutil.rmtree(old, ignore_errors=True)


NATIVE = f'''case $1 in
sh) shift; exec /bin/sh "$@" ;;
usleep) exec sleep 0.05 ;;
setsid)
	shift
	exec "{sys.executable}" -c 'import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$@"
	;;
base64)
	case ${{2:-}} in
	-d) exec "{sys.executable}" -c 'import base64, sys; source = open(sys.argv[1], "rb") if sys.argv[1:] else sys.stdin.buffer; sys.stdout.buffer.write(base64.b64decode(source.read()))' ${{3:+"$3"}} ;;
	esac
	exec "{sys.executable}" -c 'import base64, sys; base64.encode(sys.stdin.buffer, sys.stdout.buffer)'
	;;
stty)
	case $* in *" time 255") exec stty -echo -icanon min 0 time 254 ;; esac
	;;
esac
export COPYFILE_DISABLE=1
exec "$@"'''


def wrapper(path, body):
    path.write_text(f"#!/bin/sh\n{body}\n")
    path.chmod(0o755)


def init(base, script):
    base = Path(base)
    shutil.rmtree(base, ignore_errors=True)
    base.mkdir(parents=True)
    sim = Sim(base)
    root = sim.root
    plan = json.loads(PLAN.read_text())
    plan["limits"].update(nandChunk=1048576, putChunk=65536, getChunk=262144)
    for entry in plan["volumes"]:
        entry["lebs"] = SIZES[entry["name"]]
    old = {}
    for entry in plan["volumes"]:
        old[entry["name"]] = noise(entry["name"], LEB // 2 + entry["id"] * 1000)
    old["uboot_a"] = old["uboot_b"] = container("old uboot", 2)
    old["misc"] = choice(0x8F, 0x8E)
    for slot in "ab":
        old[f"boot_{slot}"] = fdt(noise(f"old boot {slot}", 200000 + ord(slot)))
        old[f"system_{slot}"] = squashfs(f"old system {slot}", 300000 + ord(slot))
    builds = [bytes.fromhex(sha(old[f"system_{slot}"])[:16]) for slot in "ab"]
    old["cache"] = record(41, 0, 7, *builds)
    old = {name: data.ljust(SIZES[name] * LEB, b"\xff") for name, data in old.items()}
    make_volumes(sim, old)
    parts = [("bl2", 1), ("bl2_backup", 1), ("fip", 2), ("dfu", 1), ("ptgpt", 1), ("info", 1), ("spare", 1)]
    flash = ubi_image(plan["volumes"], old)
    images = [b"".join(raw_peb(noise(name, 64), noise(name, 64), noise(f"{name}{i}", LEB)) for i in range(n)) for name, n in parts] + [flash]
    make_mtds(root, images, [name for name, _ in parts] + ["ubi0"])
    make_system(sim)
    user = base / "userdata"
    (user / "techo5-linux").mkdir(parents=True)
    (user / "opendot").mkdir(mode=0o700)
    mac = "02:" + ":".join(f"{byte:02X}" for byte in noise("unit", 5))
    (base / "mac").write_text(mac)
    (user / "techo5-linux/wlan-mac").write_text(f"{mac}\n")
    (user / "techo5-linux/authorized_keys").write_text("old key\n")
    (user / "opendot/satellite.args").write_text("--volume 5\n")
    publish(sim, plan, script, old["uboot_a"])


def make_volumes(sim, contents):
    for path in ("sys/class/ubi", "proc/sys/kernel/random", "dev", "run", "bin"):
        (sim.root / path).mkdir(parents=True)
    sim.vol.mkdir()
    for name, data in contents.items():
        (sim.vol / name).write_bytes(data)
        (sim.vol / name).chmod(0o600)


def make_mtds(root, images, names):
    for index, image in enumerate(images):
        (root / f"dev/mtd{index}").write_bytes(image)
        here = root / f"sys/class/mtd/mtd{index}"
        here.mkdir(parents=True)
        values = {
            "size": len(image) // (PAGE + OOB) * PAGE, "erasesize": PEB, "writesize": PAGE, "oobsize": OOB,
            "flags": "0x400" if index == 7 else "0x0", "name": names[index],
        }
        for key, value in values.items():
            (here / key).write_text(f"{value}\n")


def make_system(sim):
    (sim.root / "proc/meminfo").write_text("MemTotal: 400000 kB\nMemAvailable: 350000 kB\n")
    (sim.base / "generation").write_text("0")


def offer_commands(root, real):
    for name in set(OFFERED["commands"]) & set(OFFERED["applets"]):
        found = real or shutil.which(name)
        if found and not (root / "bin" / name).exists():
            (root / "bin" / name).symlink_to(found)


def publish(sim, plan, script, loader_before, extra=""):
    base, root = sim.base, sim.root
    helper = noise("helper", 1200)
    (base / "helper").write_bytes(helper)
    if script:
        text = Path(script).read_text()
        volumes = " ".join(f"{entry['name']}:{entry['id']}:{entry['lebs']}" for entry in plan["volumes"])
        text = re.sub(r'VOLUMES="[^"]*"', f'VOLUMES="{volumes}"', text)
        text = text.replace("20 * LEB", f"{SIZES['cache']} * LEB").replace("=/sys/", "=$OD1_ROOT/sys/").replace("=/run/", "=$OD1_ROOT/run/")
        text = text.replace("node=/dev/", "node=$OD1_ROOT/dev/").replace('[ -c "$node" ]', '[ -f "$node" ]').replace(" -user 0 -group 0", "").replace(" /dev/ubi0_", " $OD1_ROOT/dev/ubi0_")
        (root / "bin/opendot-flash").write_text(text)
    else:
        wrapper(root / "bin/opendot-flash", f'PATH=$OD1_HOST_PATH exec "{sys.executable}" "{Path(__file__).resolve()}" flash "$OD1_ROOT/.." "$@"')
    (root / "bin/opendot-flash").chmod(0o755)
    (root / "bin/reboot_arg").write_bytes(helper)
    (root / "bin/reboot_arg").chmod(0o755)
    for tool in ("nanddump", "ubiattach", "ubidetach", "ubiupdatevol"):
        wrapper(root / f"bin/{tool}", f'PATH=$OD1_HOST_PATH exec "{sys.executable}" "{Path(__file__).resolve()}" {tool} "$OD1_ROOT/.." "$@"')
    real = os.environ.get("OPENDOT_BUSYBOX") or shutil.which("busybox")
    rest = f'exec "{real}" "$@"' if real else NATIVE
    wrapper(
        root / "bin/busybox",
        f'''case " {' '.join(OFFERED["applets"])} " in
*" $1 "*) ;;
*) echo "$1: applet not found" >&2; exit 127 ;;
esac
case $1 in sh | ash | setsid) ;; *) PATH=$OD1_HOST_PATH ;; esac
case $1 in
{extra}dmesg) cat "$OD1_ROOT/../dmesg"; exit ;;
sync) exit 0 ;;
reboot) exec "{sys.executable}" "{Path(__file__).resolve()}" power "$OD1_ROOT/.." ;;
mount)
	for last; do :; done
	rmdir "$last" && exec ln -s "$OD1_ROOT/../userdata" "$last"
	;;
umount)
	[ -L "$2" ] || exit 1
	[ -e "$2/opendot.before.tar" ] || ! grep -qs '"restored"' "$OD1_ROOT/../faults.json" || "{sys.executable}" "{Path(__file__).resolve()}" cut "$OD1_ROOT/.." restored || exit 1
	rm "$2" && exec mkdir "$2"
	;;
cat)
	case $2 in */stage/name) "{sys.executable}" "{Path(__file__).resolve()}" cut "$OD1_ROOT/.." provision || exit 1 ;; esac
	;;
esac
{rest}''',
    )
    offer_commands(root, real)
    package = base / "package"
    sums = ""
    for slot, version in zip("ab", VERSIONS):
        here = package / version
        here.mkdir(parents=True)
        system = squashfs(f"new system {slot}", 400000 + ord(slot))
        files = {
            "ORIGIN": b"commit " + sha(version.encode())[:40].encode() + b"\n",
            "cannoli-612-Image": noise(f"image {slot}", 5000),
            "cannoli-612.itb": fdt(noise(f"new boot {slot}", 250000 + ord(slot))),
            "mt8519-amazon-cannoli-ro.dtb": fdt(noise("dtb", 100)),
            "system-cannoli-base.manifest": f"format 1\nslot-policy uboot\nbytes {len(system)}\nsha256 {sha(system)}\n".encode(),
            "system-cannoli-base.sqfs": system,
        }
        for name, data in files.items():
            (here / name).write_bytes(data)
            sums += f"{sha(data)}  {version}/{name}\n"
    (package / "SHA256SUMS").write_text(sums)
    new = container("new uboot", 2)
    (base / "uboot").write_bytes(new)
    (base / "uboot-fuse").write_bytes(container("fuse uboot", 3))
    for name, seed, slot in (("uboot_a", "new pair", b"a"), ("uboot_b", "new pair", b"b"), ("uboot_other", "other pair", b"b")):
        (base / f"{name}.fit").write_bytes(half(seed, slot))
    for slot in "ab":
        (base / f"installed_{slot}.fit").write_bytes(half("new pair", slot.encode(), system=b"u-boot\0"))
    flasher = fdt(noise("flasher", 300000))
    (base / "flasher.itb").write_bytes(flasher)
    plan["knownUboot"] = [sha(loader_before)]
    plan["flasherFits"] = [sha(flasher)]
    plan["flashTools"] = [sha((root / "bin/opendot-flash").read_bytes())]
    plan["rebootTools"] = [sha(helper)]
    (base / "plan.json").write_text(json.dumps(plan))
    sim.power()


def remake(base, kind):
    sim = Sim(base)
    changes = {
        "stamped": {f"uboot_{slot}": half("present", slot.encode(), 11, b"0.9.0", system=b"u-boot\0") for slot in "ab"},
        "copy-b": {"misc": choice(0x8E, 0x8F)},
        "no-choice": {"misc": choice(0x8F, 0x8E, b"\xff" * 4)},
    }[kind]
    for name, data in changes.items():
        (sim.vol / name).write_bytes(data)
    contents = {entry["name"]: (sim.vol / entry["name"]).read_bytes() for entry in sim.plan["volumes"]}
    image = ubi_image(sim.plan["volumes"], contents)
    (sim.root / "dev/mtd7").write_bytes(image)
    (sim.root / "sys/class/mtd/mtd7/size").write_text(f"{len(image) // (PAGE + OOB) * PAGE}\n")


def say(line):
    print(f"opendot-flash: {line}", flush=True)


def die(line, word="REFUSED"):
    print(f"opendot-flash: {word}: {line}", file=sys.stderr, flush=True)
    sys.exit(1)


def partner(name):
    return "uboot_b" if name == "uboot_a" else "uboot_a"


class Flash:
    def __init__(self, sim):
        self.sim = sim
        self.run = sim.root / "run/opendot-flash"
        self.state = self.run / "rollback"
        self.unit = self.run / "unit"
        self.user = sim.base / "userdata"
        self.baseline_file = self.user / "opendot.before.tar"

    def cache(self):
        data = self.sim.content("cache")
        return newest(data) if data else ([None, None], None)

    def describe(self, label, found):
        if not found:
            say(f"{label}: no valid record, U-Boot starts slot a")
            return
        say(
            f"{label}: sequence {found['seq']}, active {found['active']}, bootable {found['bootable']}, flags {found['flags']}, "
            f"max_fail {found['fails']}, builds {found['a']} {found['b']}"
        )

    def unit_now(self):
        data = self.sim.content("idme_nand")
        if data is None:
            die("idme_nand cannot be read in full")
        return sha(data)

    def unit_gate(self):
        if not self.unit.exists():
            die("the unit is not confirmed, detach and run: opendot-flash attach UNIT_SHA256")
        if self.unit.read_text().strip() != self.unit_now():
            die("this is not the unit that was confirmed at attach")

    def attach(self, wanted=None):
        self.run.mkdir(parents=True, exist_ok=True)
        self.unit.unlink(missing_ok=True)
        fresh = not self.sim.attached()
        if fresh:
            self.sim.attach()
        if wanted is not None:
            if not re.fullmatch("[0-9a-f]{64}", wanted):
                die("a SHA-256 has 64 digits")
            now = self.unit_now()
            if now != wanted:
                if fresh:
                    self.sim.detach()
                end = "UBI was attached for this check, which may move or erase blocks, and is detached again" if fresh else "UBI stays attached"
                die(f"this is another unit, its fingerprint is {now}; {end}", "FAILED")
            self.unit.write_text(f"{wanted}\n")
        self.status()
        if wanted is None:
            say("the unit is not confirmed, nothing can be written")

    def status(self):
        say("MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard")
        say("ubi0: 40 blocks, 1 bad, ro_mode 0")
        for entry in self.sim.plan["volumes"]:
            say(f"volume {entry['id']} {entry['name']} upd_marker {int(self.sim.torn(entry['name']))} corrupted 0")
        say(f"unit {self.unit_now()}")
        self.describe("cache", self.cache()[1])

    def holds(self, name, data):
        return self.sim.content(name) == data.ljust(self.sim.lebs(name) * LEB, b"\xff")

    def fit(self, name):
        return (self.sim.content(name) or b"").startswith(bytes.fromhex("d00dfeed"))

    def build(self, slot):
        data = self.sim.content(f"system_{slot}") or b""
        if not data.startswith(b"hsqs"):
            return None
        used = struct.unpack("<Q", data[40:48])[0]
        return sha(data[: (used + 4095) // 4096 * 4096])[:16]

    def bootable(self, found):
        for slot in found["bootable"]:
            if not self.fit(f"boot_{slot}") or self.build(slot) != found[slot]:
                die(f"the record names build {found[slot]} for slot {slot}, the volume holds {self.build(slot)}")

    def loader(self, name):
        return self.sim.content(name) if not self.sim.torn(name) else None

    def sound(self, name):
        data = self.loader(name)
        return data is not None and quiet(check_loader, name, data, name[-1]) is None

    def order(self):
        return ["uboot_b", "uboot_a"] if not self.sound("uboot_b") and self.sound("uboot_a") else ["uboot_a", "uboot_b"]

    def last_loader_gate(self, name, data):
        other = partner(name)
        if not self.holds(name, data) and not self.sound(other) and self.sound(name):
            die(f"{name} is the only sound loader, first write {other}")

    def partner_gate(self, name, path, data):
        other = partner(name)
        if not Container(path, data).stamp:
            if not self.holds(other, data):
                die(f"{other} does not hold this file yet, write and check it first")
            return
        if not self.sound(other):
            die(f"{other} does not hold a sound loader yet, write and check it first")
        halves = {name: (path, data), other: (other, self.loader(other))}
        reason = quiet(same_build, *halves["uboot_a"], *halves["uboot_b"])
        if reason:
            die(f"{other} does not hold the other half of this pair, {reason}")

    def record_gate(self):
        found = self.cache()[1]
        if not found or (found["active"], found["bootable"]) != ("b", "ab"):
            die("the record must name slot b and make both slots bootable before uboot_a is written")
        self.bootable(found)

    def pair_files(self, first, one, second, other):
        halves = self.check("uboot_a", first, one, False), self.check("uboot_b", second, other, False)
        same_build(first, halves[0], second, halves[1])
        return halves

    def pair_volumes(self, halves, sums):
        for name, data in zip(("uboot_a", "uboot_b"), halves):
            if not self.holds(name, data):
                die(f"{name} does not hold this file, or its upd_marker is not 0", "FAILED")
        reason = quiet(same_build, "uboot_a", self.loader("uboot_a"), "uboot_b", self.loader("uboot_b"))
        if reason:
            die(f"the volumes do not hold one pair, {reason}", "FAILED")
        say(f"VERIFIED PAIR uboot_a {sums[0]} uboot_b {sums[1]}, one build for both slots")

    def write_pair(self, first, one, second, other):
        if self.state.exists():
            die("a rollback is in progress, use: opendot-flash rollback")
        self.unit_gate()
        halves = self.pair_files(first, one, second, other)
        self.record_gate()
        order = self.order()
        say(f"order: {' '.join(order)}")
        for name in order:
            index = "ab".index(name[-1])
            self.last_loader_gate(name, halves[index])
            self.store(name, halves[index], (one, other)[index])
            if not self.sound(name):
                die(f"{name} reads back, but is not a sound loader", "FAILED")
        self.pair_volumes(halves, (one, other))

    def verify_pair(self, first, one, second, other):
        self.pair_volumes(self.pair_files(first, one, second, other), (one, other))

    def check(self, name, path, digest, gated=True):
        if gated:
            self.unit_gate()
        if name not in self.sim.plan["writable"]:
            die(f"{name} is never written by this tool")
        data = Path(path).read_bytes()
        if sha(data) != digest:
            die(f"{path} does not have the expected SHA-256")
        if len(data) > self.sim.lebs(name) * LEB:
            die(f"{path} is too long")
        if name.startswith("uboot") and len(data) != self.sim.lebs(name) * LEB:
            die(f"{path} is not a packed container")
        if name.startswith("uboot"):
            check_loader(path, data, name[-1])
        if name.startswith("boot"):
            if len(data) == 4 * LEB:
                die(f"{path} has the size of a U-Boot container, not of a kernel FIT")
            fdt_header(path, data)
        if name.startswith("system"):
            if data[:4] != b"hsqs":
                die(f"{path} is not a SquashFS")
            if len(data) < 96 or struct.unpack("<Q", data[40:48])[0] > len(data):
                die(f"{path} is cut")
        if name == "cache" and len(data) not in (2 * LEB, self.sim.lebs(name) * LEB):
            die("a cache image has another length")
        return data

    def slot_gate(self, name, strict):
        if not name.startswith(("boot_", "system_")):
            return
        copies, found = self.cache()
        self.describe("cache", found)
        slot = name[-1]
        if (found["active"] if found else "a") == slot:
            die(f"slot {slot} is the one U-Boot starts, write the other slot first")
        if strict and any(copy and copy["active"] == slot for copy in copies):
            die(f"one copy of the record still names slot {slot}")

    def store(self, name, data, digest):
        if name != "cache" and self.holds(name, data):
            say(f"{name} already holds this file, not written again")
        else:
            blank = f"boot_{name[-1]}" if name.startswith("system_") else name if name == "cache" else None
            if blank:
                say(f"emptying {blank}")
                self.sim.update(blank, b"")
                say(f"{blank} is empty, upd_marker 0")
            say(f"writing {name} ({len(data)} bytes)")
            self.sim.update(name, data)
        if not self.holds(name, data):
            die(f"the readback of {name} differs, or its upd_marker is not 0", "FAILED")
        say(f"VERIFIED {name} {len(data)} bytes {digest}, upd_marker 0, corrupted 0")

    def write(self, name, path, digest):
        if self.state.exists():
            die("a rollback is in progress, use: opendot-flash rollback")
        data = self.check(name, path, digest)
        self.slot_gate(name, True)
        if name.startswith("uboot"):
            if Container(path, data).stamp:
                die(f"{path} is half of a stamped pair, use: opendot-flash write-pair")
            if name == "uboot_b":
                self.partner_gate(name, path, data)
            else:
                self.last_loader_gate(name, data)
                self.record_gate()
        found = self.cache()[1]
        if name == "cache":
            copies, fresh = newest(data)
            if not fresh or copies[0] != copies[1]:
                die(f"{path} does not hold two identical valid records")
            self.describe("new record", fresh)
            self.bootable(fresh)
            if found and fresh["seq"] <= found["seq"]:
                die(f"the new sequence {fresh['seq']} is not above {found['seq']}")
            if found and not (self.fit("boot_a") and self.build("a")):
                die("slot a is not complete, and U-Boot starts it while cache is empty")
        self.store(name, data, digest)

    def verify(self, name, length, digest):
        data = self.sim.content(name)
        if data is None or sha(data[: int(length)]) != digest:
            die(f"{name} does not hold this content, or its upd_marker is not 0", "FAILED")
        if data[int(length):].strip(b"\xff"):
            die(f"{name} holds more than these {length} bytes", "FAILED")
        say(f"VERIFIED {name} {length} bytes {digest}, upd_marker 0, corrupted 0")

    def tree(self, top):
        return {str(path.relative_to(top)): path.read_bytes() if path.is_file() else None for path in top.rglob("*")} if top.is_dir() else None

    def restore(self, path, digest):
        data = Path(path).read_bytes()
        if sha(data) != digest:
            die(f"{path} does not have the expected SHA-256")
        saved = self.run / "saved"
        shutil.rmtree(saved, ignore_errors=True)
        saved.mkdir(parents=True)
        if data.strip(b"\0"):
            subprocess.run(["tar", "-xpf", path, "-C", saved], check=True)
        if self.baseline_file.exists():
            if self.baseline_file.read_bytes() != data:
                die(f"{path} is not the first backup, fetch that one with: opendot-flash baseline NEW_BACKUP_TAR")
            shutil.rmtree(self.user / "opendot", ignore_errors=True)
            if data.strip(b"\0"):
                subprocess.run(["tar", "-xpf", path, "-C", self.user], check=True)
            self.baseline_file.unlink()
            if self.sim.take_fault("restored"):
                self.sim.power()
                sys.exit(1)
        if self.tree(saved / "opendot") != self.tree(self.user / "opendot"):
            die(f"userdata holds no first backup, and userdata/opendot differs from {path}")
        shutil.rmtree(saved)
        say("VERIFIED userdata/opendot restored, techo5-linux unchanged")

    def copy_out(self, path):
        shutil.copyfile(self.baseline_file, path)
        say(f"first backup of userdata/opendot: SHA-256 {sha(Path(path).read_bytes())} {path}")

    def baseline(self, path):
        if Path(path).exists():
            die(f"{path} already exists")
        if not self.baseline_file.exists():
            die("userdata holds no first backup, provision has changed nothing")
        self.copy_out(path)

    def rollback(self, name, *rest):
        if name == "begin":
            if self.state.exists():
                die(f"a rollback is already in progress, the next step is {self.state.read_text().splitlines()[0]}")
            self.unit_gate()
            order = self.order()
            found = self.cache()[1]
            self.describe("cache", found)
            named = found["active"] if found else "a"
            spare = "b" if named == "a" else "a"
            self.run.mkdir(parents=True, exist_ok=True)
            steps = [*order, f"system_{spare}", f"boot_{spare}", f"cache only {spare}", f"system_{named}", f"boot_{named}", "cache saved", "userdata"]
            self.state.write_text("".join(f"{step}\n" for step in steps))
            say(f"rollback order: {order[0]}, {order[1]}, slot {spare}, a record for slot {spare} only, slot {named}, the saved cache, userdata")
            return
        if not self.state.exists():
            die("run first: opendot-flash rollback begin")
        steps = self.state.read_text().splitlines()
        if steps[0].split(" ")[0] != name:
            die(f"the next rollback step is {steps[0]}")
        path, digest = rest
        self.unit_gate()
        if name == "userdata":
            self.restore(path, digest)
        else:
            data = self.check(name, path, digest)
            self.slot_gate(name, False)
            if name.startswith("uboot"):
                if steps[1] == partner(name):
                    self.last_loader_gate(name, data)
                else:
                    self.partner_gate(name, path, data)
            if steps[0].startswith("cache only"):
                slot = steps[0][-1]
                copies, fresh = newest(data)
                if not fresh or copies[0] != copies[1] or (fresh["active"], fresh["bootable"]) != (slot, slot):
                    die(f"this record must name slot {slot} and make only it bootable")
            self.store(name, data, digest)
        if steps[1:]:
            self.state.write_text("".join(f"{step}\n" for step in steps[1:]))
            say(f"next rollback step: {steps[1]}")
        else:
            self.state.unlink()
            say("rollback finished")

    def provision(self, stage, backup):
        if self.state.exists():
            die("a rollback is in progress")
        self.unit_gate()
        stage, backup, user = Path(stage), Path(backup), self.user
        names = sorted(path.name for path in stage.iterdir())
        if any(name not in ("api.key", "ha-ca.pem", "name", "ota", "satellite.args") for name in names):
            die("a file does not belong into userdata/opendot")
        if (stage / "ota").exists() and sorted(path.name for path in (stage / "ota").iterdir()) != OTA:
            die("ota must hold exactly five files")
        settings = stage / "satellite.args"
        if settings.exists() and re.search(rb"(?im)^[ \t\r\v\f]*--output|speaker", settings.read_bytes()):
            die("satellite.args sets an output, and playback is on hold")
        if self.baseline_file.exists():
            if not backup.exists():
                self.copy_out(backup)
            elif backup.read_bytes() != self.baseline_file.read_bytes():
                die(f"{backup} is not the first backup, fetch that one with: opendot-flash baseline NEW_BACKUP_TAR")
            say("an earlier provision may have changed userdata/opendot, the first backup is kept and no other is made")
        else:
            if backup.exists():
                die(f"{backup} already exists")
            if (user / "opendot").is_dir():
                subprocess.run(["tar", "-cf", backup, "-C", user, "opendot"], check=True)
            else:
                backup.write_bytes(bytes(1024))
            shutil.copyfile(backup, self.baseline_file)
            say(f"saved the first backup of userdata/opendot, also on userdata: SHA-256 {sha(backup.read_bytes())} {backup}")
        (user / "opendot").mkdir(mode=0o700, exist_ok=True)
        for name in [name for name in names if name != "ota"]:
            shutil.copy(stage / name, user / "opendot" / name)
            if self.sim.take_fault("provision"):
                self.sim.power()
                sys.exit(1)
            say(f"VERIFIED userdata/opendot/{name}")
        if (stage / "ota").exists():
            shutil.rmtree(user / "opendot/ota", ignore_errors=True)
            shutil.copytree(stage / "ota", user / "opendot/ota")
            for name in OTA:
                say(f"VERIFIED userdata/opendot/ota/{name}")
        say("VERIFIED techo5-linux unchanged")

    def main(self, command, *rest):
        if command == "attach":
            self.attach(*rest)
        elif command == "detach":
            if self.sim.take_fault("detach"):
                die("ubidetach failed")
            self.sim.detach()
            self.unit.unlink(missing_ok=True)
            say("ubi0 is detached; go on with block status for a bench check, or end the session with: reboot -f, then cut the power for 10 s")
        elif not self.sim.attached():
            die("ubi0 is not attached, run: opendot-flash attach")
        else:
            getattr(self, command.replace("-", "_"))(*rest)


def ubiupdatevol(sim, *args):
    empty = args[0] == "-t"
    node = args[1] if empty else args[0]
    index = int(re.search(r"ubi0_(\d+)$", node).group(1))
    name = next(entry["name"] for entry in sim.plan["volumes"] if entry["id"] == index)
    sim.update(name, b"" if empty else Path(args[1]).read_bytes())


def nanddump(sim, *args):
    options = {args[i]: args[i + 1] for i in range(len(args) - 1) if args[i] in ("-s", "-l", "-f")}
    offset, length = int(options["-s"]), int(options["-l"])
    ratio = (PAGE + OOB) / PAGE
    with open(args[-1], "rb") as source:
        source.seek(int(offset * ratio))
        data = source.read(int(length * ratio))
    index = int(args[-1][-1])
    for mtd, at in sim.faults().get("ecc", []):
        if mtd == index and offset <= at < offset + length:
            print(f"ECC: 1 uncorrectable bitflip(s) at offset 0x{at:08x}", file=sys.stderr)
    Path(options["-f"]).write_bytes(data)


def boot(sim, nonce, trial=None):
    misc = sim.content("misc")
    first = sorted(("uboot_a", "uboot_b"), key=lambda name: -(misc[0x365 + "ab".index(name[-1])] & 15))
    running = next((name for name in first if not sim.torn(name) and sim.content(name).startswith(bytes.fromhex("d00dfeed"))), None)
    if not running:
        sys.exit("DEAD no U-Boot")
    old = sha(sim.content(running)) in sim.plan["knownUboot"]
    stamp = Container(running, sim.content(running)).stamp
    data = sim.content("cache")
    found = newest(data)[1] if data else None
    slot = found["active"] if found else "a"
    marker = sim.base / "trialed"
    reason = "trial-failed" if marker.exists() else "normal"
    marker.unlink(missing_ok=True)
    if trial:
        if not found or trial not in found["bootable"]:
            sys.exit("DEAD this slot is not bootable")
        slot, reason = trial, "trial"
        marker.touch()
    flash = Flash(sim)
    if not flash.fit(f"boot_{slot}") or not flash.build(slot) or (found and flash.build(slot) != found[slot]):
        sys.exit(f"DEAD slot {slot}")
    image = sim.content(f"boot_{slot}")
    fit = "none" if old else sha(image[: struct.unpack(">I", image[4:8])[0]])
    mac = (sim.base / "mac").read_text().lower()
    word = lambda value: value.encode().hex() + "00"
    body = (
        f"{nonce} slot={word(slot)} reason={word(reason)} trial={int(bool(trial)):08x} seq={found['seq'] if found else 0:08x} fit={fit} "
        f"uboot={word(stamp['id']) if stamp else 'none'} boot={uuid.uuid4()} up=61 mac={sha((nonce + mac).encode())}"
    )
    print(f"OPENDOT-REPORT 1 {body} sum={sha(body.encode())[:8]}")


FAULTS = ("other-bl2", "other-tee", "rollback-3", "misc-b", "misc-not-successful", "one-table", "upd-marker", "has-techo5", "has-record")
FACTORY_PEBS = 48
FACTORY_LOADERS = ("uboot_a", "uboot_b")
FACTORY_SYSTEMS = ["system_b", "boot_b", "system_a", "boot_a", "cache"]
ACCESS_FILES = ["wpa_supplicant.conf", "authorized_keys", "dropbear_ed25519_host_key"]
USAGE = """usage: opendot-flash attach [UNIT_SHA256]
       opendot-flash status
       opendot-flash write VOLUME FILE SHA256
       opendot-flash verify VOLUME BYTES SHA256
       opendot-flash write-pair UBOOT_A_FIT SHA256 UBOOT_B_FIT SHA256
       opendot-flash verify-pair UBOOT_A_FIT SHA256 UBOOT_B_FIT SHA256
       opendot-flash rollback begin
       opendot-flash rollback VOLUME FILE SHA256
       opendot-flash rollback userdata BACKUP_TAR SHA256
       opendot-flash rollback factory SUMS SHA256
       opendot-flash access ACCESS_DIR
       opendot-flash access check
       opendot-flash access undo ACCESS_DIR
       opendot-flash provision STAGE_DIR BACKUP_TAR
       opendot-flash baseline NEW_BACKUP_TAR
       opendot-flash detach
bench checks only:
       opendot-flash bench save NEW_DIR
       opendot-flash bench break uboot_a|uboot_b BROKEN_FIT SHA256 SAVED_DIR SUMS_SHA256
       opendot-flash bench restore SAVED_DIR SUMS_SHA256
       opendot-flash block status UNIT_SHA256
       opendot-flash block save UNIT_SHA256 BLOCK NEW_FILE
       opendot-flash block write UNIT_SHA256 BLOCK FILE SHA256 SAVED_DIR SUMS_SHA256
       opendot-flash table status UNIT_SHA256
       opendot-flash table add UNIT_SHA256 0|1 whole|torn front|behind
       opendot-flash table drop UNIT_SHA256 0|1"""


def pages(raw):
    return b"".join(raw[at:at + PAGE] for at in range(0, len(raw), PAGE + OOB))


def identity_volume():
    data = b"beefdeed2.1".ljust(16, b"\0")
    for name, value in ((b"serial", b"SIMULATED"), (b"mac_addr", b"020000000001")):
        data += name.ljust(16, b"\0") + struct.pack("<I", len(value)) + bytes(8) + value
    return data.ljust(LEB, b"\0")


def factory_contents(plan, fault):
    old = {entry["name"]: noise(f"factory {entry['name']}", LEB // 2 + entry["id"] * 1000) for entry in plan["volumes"]}
    old["uboot_a"] = old["uboot_b"] = container("factory uboot", 2)
    chosen = [("conf-1", [(VERSION, struct.pack(">I", 2))], [])]
    old["tee1"] = old["tee2"] = fdt(noise("factory tee", 100000), [("configurations", [], chosen)])
    for first in ("scp", "mcupm"):
        old[f"{first}_a"] = old[f"{first}_b"] = noise(f"factory {first}", 100000)
    old["misc"] = choice(0x8F, 0x8E)
    old["idme_nand"] = identity_volume()
    return {name: data.ljust(SIZES[name] * LEB, b"\xff") for name, data in old.items()}


def factory_ubi(sim, contents, markers):
    image = 0x51A7E001
    volumes = sim.plan["volumes"]
    table = volume_table(volumes, markers)
    copies = (0,) if json.loads((sim.base / "factory").read_text())["oneTable"] else (0, 1)
    blocks = [raw_peb(ec_header(3, image), vid_header(0x7FFFEFFF, lnum, 100 + lnum, layout=True), table) for lnum in copies]
    sqnum = 102
    for entry in volumes:
        for lnum in range(entry["lebs"]):
            leb = contents[entry["name"]][lnum * LEB:(lnum + 1) * LEB]
            if leb.strip(b"\xff"):
                blocks.append(raw_peb(ec_header(5, image), vid_header(entry["id"], lnum, sqnum), leb))
                sqnum += 1
    blank = b"\xff" * (PEB // PAGE * (PAGE + OOB))
    return b"".join(blocks) + blank * (FACTORY_PEBS - len(blocks))


def write_ubi(sim):
    contents, markers = {}, set()
    for entry in sim.plan["volumes"]:
        name = entry["name"]
        path = sim.vol / name
        if sim.torn(name):
            markers.add(name)
            path.chmod(0o600)
            contents[name] = path.read_bytes()
            path.chmod(0)
        else:
            contents[name] = path.read_bytes()
    (sim.root / "dev/mtd7").write_bytes(factory_ubi(sim, contents, markers))


def factory(base, fault=None, script=None):
    if fault not in (None, "-", *FAULTS):
        sys.exit(f"unknown fault {fault}")
    base = Path(base)
    shutil.rmtree(base, ignore_errors=True)
    base.mkdir(parents=True)
    sim = Sim(base)
    root = sim.root
    plan = json.loads(PLAN.read_text())
    plan["limits"].update(nandChunk=1048576, putChunk=65536, getChunk=262144)
    for entry in plan["volumes"]:
        entry["lebs"] = SIZES[entry["name"]]
    sim.plan = plan
    contents = factory_contents(plan, fault)
    bl2 = raw_peb(noise("bl2 ec", 64), noise("bl2 vid", 64), noise("bl2", LEB))
    names = [part["name"] for part in plan["known"]["partitions"]]
    plan["known"]["bl2Prefix"] = sha(pages(bl2))[:16]
    plan["known"]["firmware"] = {
        "tee": sha(contents["tee1"]), "scp": sha(contents["scp_a"]), "mcupm": sha(contents["mcupm_a"]),
    }
    loader_before = contents["uboot_a"]
    changes = {
        "other-tee": {name: fdt(noise("other tee", 100000), [("configurations", [], [("conf-1", [(VERSION, struct.pack(">I", 2))], [])])])
                      for name in ("tee1", "tee2")},
        "rollback-3": {name: container("factory uboot", 3) for name in FACTORY_LOADERS},
        "misc-b": {"misc": choice(0x8E, 0x8F)},
        "misc-not-successful": {"misc": choice(0x3F, 0x3E)},
        "has-record": {"cache": record(5, 0, 1, bytes(8), bytes(8))},
    }.get(fault, {})
    for name, data in changes.items():
        contents[name] = data.ljust(SIZES[name] * LEB, b"\xff")
    if fault == "other-bl2":
        bl2 = raw_peb(noise("bl2 ec", 64), noise("bl2 vid", 64), noise("other bl2", LEB))
    (base / "factory").write_text(json.dumps({"oneTable": fault == "one-table"}))
    make_volumes(sim, contents)
    if fault == "upd-marker":
        sim.set_torn("system_a", True)
    reserve = b"".join(raw_peb(noise("reserve", 64), noise("reserve", 64), noise(f"reserve{i}", LEB)) for i in range(3))
    make_mtds(root, [bl2 if index % 2 == 0 else reserve for index in range(7)] + [bytes(FACTORY_PEBS * PEB // PAGE * (PAGE + OOB))], names)
    write_ubi(sim)
    for part, index in zip(plan["known"]["partitions"], range(8)):
        part["bytes"] = int((root / f"sys/class/mtd/mtd{index}/size").read_text())
    make_system(sim)
    user = base / "userdata"
    (user / "data").mkdir(parents=True)
    (user / "data/factory.prop").write_text("factory\n")
    (base / "mac").write_text("02:" + ":".join(f"{byte:02X}" for byte in noise("unit", 5)))
    if fault == "has-techo5":
        (user / "techo5-linux").mkdir()
        (user / "techo5-linux/wlan-mac").write_text("02:00:00:00:00:01\n")
    publish(sim, plan, script, loader_before, '''wc) "$@" | tr -d ' '; exit ;;
chown) exit 0 ;;
''')


def wpa_fault(text):
    lines = text.split("\n")[:-1]
    inside, seen, found = 0, {}, False

    def valid(name, line):
        if name == "ssid":
            return bool(re.fullmatch('ssid=".+"', line)) and len(line) <= 39 or bool(re.fullmatch("ssid=[0-9a-fA-F]+", line)) and len(line) % 2 and len(line) <= 69
        if name == "psk":
            return bool(re.fullmatch('psk=".+"', line)) and 14 <= len(line) <= 69 or bool(re.fullmatch("psk=[0-9a-fA-F]+", line)) and len(line) == 68
        return bool(re.fullmatch(
            "key_mgmt=(WPA-PSK|SAE|WPA-PSK SAE|SAE WPA-PSK|NONE)|proto=(RSN|WPA|RSN WPA|WPA RSN)|(pairwise|group)=(CCMP|TKIP|CCMP TKIP|TKIP CCMP)"
            "|(scan_ssid|disabled)=[01]|mode=[0-5]|ieee80211w=[0-2]|priority=[0-9]+", line))

    wrong = 0
    for number, raw in enumerate(lines, 1):
        line = raw.strip(" \t")
        if re.match(r"network[ \t]*=", line):
            if inside:
                break
            if line != "network={":
                wrong = number
                break
            inside, seen = number, {}
            continue
        if not inside and line.startswith("country=") and not re.fullmatch("country=[A-Z][A-Z]", line):
            wrong = number
            break
        if not inside or not line or line.startswith("#"):
            continue
        if line == "}":
            open_network = seen.get("key_mgmt") == "key_mgmt=NONE"
            if "ssid" not in seen or ("psk" not in seen) != open_network or seen.get("key_mgmt") == "key_mgmt=SAE" and '"' not in seen.get("psk", ""):
                wrong = inside
                break
            if seen.get("disabled") != "disabled=1" and ("mode" not in seen or seen["mode"] == "mode=0"):
                found = True
            inside = 0
            continue
        name = line.split("=")[0]
        if name in seen or not valid(name, line):
            wrong = number
            break
        seen[name] = line
    if wrong:
        return f"line {wrong} is not of a kind that this tool knows: ssid and psk of WPA2 or WPA3, or an open network, each field once, no comment behind a value"
    if inside:
        return f"the network block of line {inside} does not end"
    return None if found else "no network block that is not disabled"


def present(path):
    return os.path.lexists(path)


def regular(path):
    return Path(path).is_file() and not Path(path).is_symlink()


def plain(path, low, high):
    if not regular(path):
        die(f"{path} is not a regular file")
    size = Path(path).stat().st_size
    if not low <= size <= high:
        die(f"{path} has {size} bytes, expected {low} to {high}")
    return Path(path).read_bytes()


def no_nul_or_cr(path, data):
    if b"\0" in data or b"\r" in data:
        die(f"{path} holds a NUL or CR byte")


def hex_key(path):
    if not re.fullmatch(rb"[0-9a-f]{64}\n", plain(path, 65, 65)):
        die(f"{path} is not 64 lowercase hex digits and a newline")


def ssh_key(path):
    if not re.fullmatch(rb"ssh-ed25519 [A-Za-z0-9+/]{68}\n?", plain(path, 81, 81)):
        die(f"{path} is not one ssh-ed25519 line without comment")


def globbed(folder):
    names = sorted(os.listdir(folder))
    return [f"{folder}/{name}" for name in names if not name.startswith(".")] + [f"{folder}/{name}" for name in names if name.startswith(".")]


def check_stage(stage):
    if not os.path.isdir(stage) or os.path.islink(stage):
        die(f"{stage} is not a directory")
    entries = globbed(stage)
    for path in entries:
        name = os.path.basename(path)
        if name == "api.key":
            plain(path, 1, 256)
        elif name == "ha-ca.pem":
            plain(path, 1, 65536)
        elif name == "name":
            data = plain(path, 2, 32)
            if data.count(b"\n") != 1 or not re.search(rb"(?m)^[a-z0-9]([a-z0-9-]*[a-z0-9])?$", data):
                die("name is not 1 to 31 lowercase letters, digits and hyphens on one line")
        elif name == "satellite.args":
            if re.search(rb"(?im)^[ \t\r\v\f]*--output|speaker", plain(path, 1, 4096)):
                die("satellite.args sets an output, and playback is on hold")
        elif name == "ota":
            if not os.path.isdir(path) or os.path.islink(path):
                die(f"{path} is not a directory")
        else:
            die(f"{path} does not belong into userdata/opendot")
    if not entries:
        die(f"{stage} is empty")
    if not os.path.isdir(f"{stage}/ota"):
        return
    if sorted(os.listdir(f"{stage}/ota")) != OTA:
        die(f"ota must hold exactly: {' '.join(OTA)}")
    plain(f"{stage}/ota/device.seed", 32, 32)
    hex_key(f"{stage}/ota/approver.pub")
    hex_key(f"{stage}/ota/controller.pub")
    ssh_key(f"{stage}/ota/install.pub")
    ssh_key(f"{stage}/ota/control.pub")
    if Path(f"{stage}/ota/install.pub").read_bytes() == Path(f"{stage}/ota/control.pub").read_bytes():
        die("install.pub and control.pub are the same key")


def check_access(folder):
    if not os.path.isdir(folder) or os.path.islink(folder):
        die(f"{folder} is not a directory")
    for path in globbed(folder):
        if os.path.basename(path) not in (*ACCESS_FILES, "wlan-mac"):
            die(f"{path} does not belong into userdata/techo5-linux")
        if not regular(path):
            die(f"{path} is not a regular file")
    for name in ACCESS_FILES:
        if not os.path.isfile(f"{folder}/{name}"):
            die(f"{folder} has no {name}")
    wifi = f"{folder}/wpa_supplicant.conf"
    data = plain(wifi, 1, 65536)
    no_nul_or_cr(wifi, data)
    if not data.endswith(b"\n"):
        die(f"{wifi} does not end with a newline")
    fault = wpa_fault(data.decode("latin-1"))
    if fault:
        die(f"{wifi}: {fault}")
    keys = f"{folder}/authorized_keys"
    data = plain(keys, 81, 324)
    no_nul_or_cr(keys, data)
    count = data.count(b"\n")
    lines = data.split(b"\n")[:count]
    good = [line for line in lines if re.fullmatch(rb"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI[A-P][A-Za-z0-9+/]{42}", line)]
    if len(data) != count * 81 or len(good) != count:
        die(f"{keys} is not 1 to 4 ssh-ed25519 keys without options or comments, one on a line")
    if len(set(lines)) != count:
        die(f"{keys} has a key twice")
    host = f"{folder}/dropbear_ed25519_host_key"
    if plain(host, 83, 83)[:19] != bytes.fromhex("0000000b7373682d6564323535313900000040"):
        die(f"{host} is not an ed25519 host key of Dropbear")
    names = list(ACCESS_FILES)
    mac = f"{folder}/wlan-mac"
    if os.path.isfile(mac):
        data = plain(mac, 13, 18)
        no_nul_or_cr(mac, data)
        if data.count(b"\n") != 1 or not re.fullmatch(rb"(?:[0-9a-f]{12}|(?:[0-9a-f]{2}:){5}[0-9a-f]{2})\n", data):
            die(f"{mac} is not one line with a MAC address in lowercase hex digits")
        digits = data.replace(b":", b"").replace(b"\n", b"").decode()
        if digits in ("0" * 12, "f" * 12) or digits[1] in "13579bdf":
            die(f"{mac} is not the address of one station")
        names.append("wlan-mac")
    return names


def access_path(name):
    return f"dropbear/{name}" if name == "dropbear_ed25519_host_key" else name


def snapshot(top, skip=()):
    found = {}
    for path in sorted(top.rglob("*")):
        name = str(path.relative_to(top))
        if name.split("/")[0] in skip:
            continue
        found[name] = (stat.S_IMODE(path.lstat().st_mode), path.read_bytes() if regular(path) else None)
    return found


class FactoryFlash(Flash):
    def cut(self, name):
        if self.sim.take_fault(name):
            self.sim.power()
            sys.exit(1)

    def usage(self):
        print(USAGE, file=sys.stderr, flush=True)
        sys.exit(2)

    def sha_ok(self, value):
        if len(value) != 64:
            die("a SHA-256 has 64 digits")
        if not re.fullmatch("[0-9a-f]*", value):
            die("a SHA-256 has only lowercase hex digits")

    def ubi_gate(self):
        if not self.sim.attached():
            die("ubi0 is not attached, run: opendot-flash attach")

    def capacity(self, name):
        if name not in {entry["name"] for entry in self.sim.plan["volumes"]}:
            die(f"there is no volume {name}")
        return self.sim.lebs(name) * LEB

    def main(self, command, *rest):
        if command == "attach":
            if len(rest) > 1:
                self.usage()
            if rest:
                self.sha_ok(rest[0])
            self.attach(*rest)
        elif command == "status":
            if rest:
                self.usage()
            self.ubi_gate()
            self.status()
        elif command == "detach":
            if rest:
                self.usage()
            Flash.main(self, command)
        elif command in ("write", "verify", "write-pair", "verify-pair", "rollback", "provision", "access", "baseline"):
            getattr(self, command.replace("-", "_"))(*rest)
        else:
            self.usage()

    def status(self):
        def number(name):
            return (self.sim.root / f"sys/class/ubi/ubi0/{name}").read_text().strip()

        say("MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard")
        say(f"ubi0: {number('total_eraseblocks')} blocks, {number('bad_peb_count')} bad, ro_mode 0")
        for entry in self.sim.plan["volumes"]:
            say(f"volume {entry['id']} {entry['name']} upd_marker {int(self.sim.torn(entry['name']))} corrupted 0")
        say(f"unit {self.unit_now()}")
        self.describe("cache", self.cache()[1])

    def holds(self, name, data):
        have = self.sim.content(name)
        return have is not None and have[: len(data)] == data

    def blank_after(self, name, length):
        have = self.sim.content(name)
        return have is not None and not have[length:].strip(b"\xff")

    def write_pair(self, *args):
        if self.state.exists():
            die("a rollback is in progress, use: opendot-flash rollback")
        if len(args) != 4:
            self.usage()
        self.ubi_gate()
        super().write_pair(*args)

    def verify_pair(self, *args):
        self.ubi_gate()
        if len(args) != 4:
            self.usage()
        super().verify_pair(*args)

    def bootable(self, found):
        for slot in "ab":
            if slot not in found["bootable"]:
                continue
            if not self.fit(f"boot_{slot}"):
                die(f"the record makes slot {slot} bootable, but boot_{slot} holds no FIT")
            have = self.build(slot)
            if not have:
                die(f"the record makes slot {slot} bootable, but system_{slot} holds no system")
            if have != found[slot]:
                die(f"the record names build {found[slot]} for slot {slot}, the volume holds {have}")

    def check(self, name, path, digest, gated=True):
        if not regular(path) or not os.path.getsize(path):
            die(f"{path} is not a regular file with content")
        self.sha_ok(digest)
        capacity = self.capacity(name)
        data = Path(path).read_bytes()
        if len(data) > capacity:
            die(f"{path} has {len(data)} bytes, {name} only {capacity}")
        if sha(data) != digest:
            die(f"{path} does not have the expected SHA-256")
        if name in FACTORY_LOADERS:
            if len(data) != capacity:
                die(f"{path} is not a packed container of {capacity} bytes")
            check_loader(path, data, name[-1])
        elif name in ("boot_a", "boot_b"):
            if len(data) == 4 * LEB:
                die(f"{path} has the size of a U-Boot container, not of a kernel FIT")
            fdt_header(path, data)
        elif name in ("system_a", "system_b"):
            if data[:4] != b"hsqs":
                die(f"{path} is not a SquashFS")
            if len(data) < 96 or struct.unpack("<Q", data[40:48])[0] > len(data):
                die(f"{path} is cut")
        elif name == "cache":
            if len(data) not in (2 * LEB, capacity):
                die(f"a cache image has {2 * LEB} or {capacity} bytes")
        else:
            die(f"{name} is never written by this tool")
        return data

    def store(self, name, data, digest):
        if name != "cache" and self.holds(name, data) and self.blank_after(name, len(data)):
            say(f"{name} already holds this file, not written again")
        else:
            blank = f"boot_{name[-1]}" if name.startswith("system_") else name if name == "cache" else None
            if blank:
                say(f"emptying {blank}")
                self.sim.update(blank, b"")
                say(f"{blank} is empty, upd_marker 0")
            say(f"writing {name} ({len(data)} bytes)")
            self.sim.update(name, data)
        if not self.holds(name, data):
            die(f"the readback of {name} differs, or its upd_marker is not 0", "FAILED")
        if not self.blank_after(name, len(data)):
            die(f"{name} is not blank behind the file", "FAILED")
        say(f"VERIFIED {name} {len(data)} bytes {digest}, upd_marker 0, corrupted 0")

    def write(self, *args):
        if len(args) != 3:
            self.usage()
        if self.state.exists():
            die("a rollback is in progress, use: opendot-flash rollback")
        self.ubi_gate()
        self.unit_gate()
        super().write(*args)

    def verify(self, *args):
        if len(args) != 3:
            self.usage()
        name, length, digest = args
        if not re.fullmatch("[1-9][0-9]{0,9}", length):
            die(f"invalid length {length}")
        self.sha_ok(digest)
        self.ubi_gate()
        capacity, length = self.capacity(name), int(length)
        if length > capacity:
            die(f"{name} has only {capacity} bytes")
        data = self.sim.content(name)
        if data is None or sha(data[:length]) != digest:
            die(f"{name} does not hold this content, or its upd_marker is not 0", "FAILED")
        if not self.blank_after(name, length):
            die(f"{name} holds more than these {length} bytes", "FAILED")
        say(f"VERIFIED {name} {length} bytes {digest}, upd_marker 0, corrupted 0")

    def next_step(self):
        return self.state.read_text().split("\n")[0]

    def finish_step(self):
        steps = self.state.read_text().splitlines()[1:]
        if steps:
            self.state.write_text("".join(f"{step}\n" for step in steps))
            say(f"next rollback step: {steps[0]}")
        else:
            self.state.unlink()
            say("rollback finished")

    def listed(self, pattern):
        found = re.findall(f"(?m)^([0-9a-f]{{64}})  {pattern}$", (self.run / "factory").read_text("latin-1"))
        return "\n".join(found)

    def unit_line(self):
        return sha(f"{sha(f'opendot-save {self.unit_now()}'.encode())}\n".encode())

    def factory_list(self, path, digest):
        if not regular(path):
            die(f"{path} is not a regular file")
        self.sha_ok(digest)
        self.run.mkdir(parents=True, exist_ok=True)
        data = Path(path).read_bytes()[:4096]
        (self.run / "factory").write_bytes(data)
        if sha(data) != digest:
            die(f"{path} does not have the expected SHA-256")
        if data.count(b"\n") != 8:
            die(f"{path} is not the list of a whole save, save again without naming volumes")
        text = data.decode("latin-1")
        for name in [*FACTORY_SYSTEMS, *FACTORY_LOADERS]:
            if len(re.findall(f"(?m)^[0-9a-f]{{64}}  {name}[.]bin$", text)) != 1:
                die(f"{path} has no single line for {name}.bin, save again without naming volumes")
        if len(re.findall("(?m)^[0-9a-f]{64}  unit$", text)) != 1:
            die(f"{path} does not say on which unit it was saved")

    def factory_file(self, name, path, digest):
        if not regular(path):
            die(f"{path} is not a regular file")
        self.sha_ok(digest)
        if digest != self.listed(f"{name}[.]bin"):
            die(f"the list has another SHA-256 for {name}")
        capacity = self.capacity(name)
        data = Path(path).read_bytes()
        if len(data) != capacity:
            die(f"{path} has {len(data)} bytes, not the {capacity} of {name}")
        if sha(data) != digest:
            die(f"{path} does not have the SHA-256 that the list has for {name}")
        if name in FACTORY_LOADERS:
            check_loader(path, data, name[-1])
        return data

    def factory_begin(self, path, digest):
        if self.state.exists():
            die(f"a rollback is already in progress, the next step is {self.next_step()}")
        self.ubi_gate()
        self.unit_gate()
        self.factory_list(path, digest)
        if self.listed("unit") != self.unit_line():
            die(f"{path} was saved on another unit")
        beside = path.rsplit("/", 1)[0] if "/" in path else "."
        for name in FACTORY_LOADERS:
            self.factory_file(name, f"{beside}/{name}.bin", self.listed(f"{name}[.]bin"))
        order = ["uboot_b", "uboot_a"]
        if not self.sound("uboot_a"):
            if self.sound("uboot_b"):
                order = ["uboot_a", "uboot_b"]
            else:
                say("neither uboot_a nor uboot_b is known to be sound, do not start from the NAND before the loader steps")
        self.state.write_text("".join(f"{name} factory\n" for name in [*FACTORY_SYSTEMS, *order, "userdata"]))
        say(f"factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, {order[0]}, {order[1]}, userdata")
        say("every volume gets its saved content back as it is, no slot has to stay bootable")

    def rollback(self, *args):
        if not args:
            self.usage()
        if args[0] == "begin":
            if len(args) != 1:
                self.usage()
            if self.state.exists():
                die(f"a rollback is already in progress, the next step is {self.next_step()}")
            self.ubi_gate()
            self.unit_gate()
            return super().rollback("begin")
        if len(args) != 3:
            self.usage()
        if args[0] == "factory":
            return self.factory_begin(args[1], args[2])
        if not self.state.exists() or not self.state.stat().st_size:
            die("run first: opendot-flash rollback begin")
        name, path, digest = args
        step = self.next_step()
        if step.split(" ")[0] != name:
            die(f"the next rollback step is {step}")
        self.ubi_gate()
        self.unit_gate()
        if name == "userdata":
            self.restore(path, digest)
            self.finish_step()
            if step == "userdata factory":
                say("now remove the access files: opendot-flash access undo ACCESS_DIR")
            return
        if step.endswith(" factory"):
            data = self.factory_file(name, path, digest)
            if name in FACTORY_LOADERS:
                self.last_loader_gate(name, data)
            self.store(name, data, digest)
            return self.finish_step()
        data = self.check(name, path, digest)
        self.slot_gate(name, False)
        if name in FACTORY_LOADERS:
            if self.state.read_text().splitlines()[1] == partner(name):
                self.last_loader_gate(name, data)
            else:
                self.partner_gate(name, path, data)
        if step.startswith("cache "):
            copies, fresh = newest(data)
            if step.startswith("cache only "):
                if not fresh or copies[0] != copies[1]:
                    die(f"{path} does not hold two identical valid records")
                slot = step[-1]
                if (fresh["active"], fresh["bootable"]) != (slot, slot):
                    die(f"this record must name slot {slot} and make only it bootable")
                self.describe("new record", fresh)
            else:
                self.describe("saved cache", fresh)
        self.store(name, data, digest)
        self.finish_step()

    def first_backup(self):
        if not present(self.baseline_file):
            return False
        if not regular(self.baseline_file) or not self.baseline_file.stat().st_size:
            die("the first backup on userdata is not a regular file")
        return True

    def restore(self, path, digest):
        if not regular(path) or not os.path.getsize(path):
            die(f"{path} is not a regular file")
        self.sha_ok(digest)
        data = Path(path).read_bytes()
        if sha(data) != digest:
            die(f"{path} does not have the expected SHA-256")
        saved = self.run / "saved"
        shutil.rmtree(saved, ignore_errors=True)
        saved.mkdir(parents=True)
        if data.strip(b"\0"):
            if subprocess.run(["tar", "-xpf", path, "-C", saved], capture_output=True).returncode:
                die(f"{path} is not a tar archive")
            if os.listdir(saved) != ["opendot"] or not (saved / "opendot").is_dir() or (saved / "opendot").is_symlink():
                die(f"{path} does not hold exactly the directory opendot")
        held = self.user / "opendot"

        def restored():
            if (saved / "opendot").is_dir():
                return held.is_dir() and not held.is_symlink() and self.tree(saved / "opendot") == self.tree(held)
            return not present(held)

        if self.first_backup():
            if self.baseline_file.read_bytes() != data:
                die(f"{path} is not the first backup, fetch that one with: opendot-flash baseline NEW_BACKUP_TAR")
            shutil.rmtree(held, ignore_errors=True)
            if (saved / "opendot").is_dir():
                subprocess.run(["tar", "-xpf", path, "-C", self.user], check=True)
            if not restored():
                die("userdata/opendot differs from the backup", "FAILED")
            self.baseline_file.unlink()
            Path(f"{self.baseline_file}.new").unlink(missing_ok=True)
            self.cut("restored")
        if not restored():
            die(f"userdata holds no first backup, and userdata/opendot differs from {path}")
        Path(f"{self.baseline_file}.new").unlink(missing_ok=True)
        shutil.rmtree(saved)
        say("VERIFIED userdata/opendot restored, techo5-linux unchanged")

    def userdata_gate(self):
        if self.sim.content("userdata") is None:
            die("userdata has an upd_marker or is corrupted")

    def access_gate(self, folder=None):
        if self.state.exists():
            die("a rollback is in progress")
        self.ubi_gate()
        self.unit_gate()
        self.userdata_gate()
        return check_access(folder) if folder is not None else None

    def matches(self, folder, names):
        held = self.user / "techo5-linux"
        if not held.is_dir() or held.is_symlink() or not (held / "dropbear").is_dir() or (held / "dropbear").is_symlink():
            return False
        wanted = sorted(["dropbear", *(access_path(name) for name in names)])
        if sorted(str(path.relative_to(held)) for path in held.rglob("*")) != wanted:
            return False
        return all(regular(held / access_path(name)) and (held / access_path(name)).read_bytes() == Path(f"{folder}/{name}").read_bytes()
                   for name in names)

    def modes(self, names):
        held = self.user / "techo5-linux"
        mode = lambda path: stat.S_IMODE(path.stat().st_mode)
        return all(mode(path) == 0o700 for path in (held, held / "dropbear")) and all(mode(held / access_path(name)) == 0o600 for name in names)

    def rest(self):
        return snapshot(self.user, ("techo5-linux", "techo5-linux.new"))

    def write_access(self, folder, names):
        made = self.user / "techo5-linux.new"
        for path in (made, made / "dropbear"):
            path.mkdir()
            path.chmod(0o700)
        for name in names:
            target = made / access_path(name)
            target.write_bytes(Path(f"{folder}/{name}").read_bytes())
            target.chmod(0o600)
            self.cut("access")
        made.rename(self.user / "techo5-linux")

    def access_undo(self, folder, names):
        for path in (self.user / "opendot", self.baseline_file, Path(f"{self.baseline_file}.new")):
            if present(path):
                die("userdata still holds opendot or its first backup, take them back first with: opendot-flash rollback")
        before = self.rest()
        held, made = self.user / "techo5-linux", self.user / "techo5-linux.new"
        if present(held):
            if not self.matches(folder, names):
                die(f"userdata/techo5-linux does not hold exactly the files of {folder}, nothing is removed")
            shutil.rmtree(made, ignore_errors=True)
            held.rename(made)
            self.cut("access-undo")
        shutil.rmtree(made, ignore_errors=True)
        if present(held) or present(made):
            die("userdata/techo5-linux is still there", "FAILED")
        if self.rest() != before:
            die("userdata changed outside techo5-linux", "FAILED")
        say("VERIFIED userdata has no techo5-linux, the rest of userdata unchanged")

    def access_check(self, *args):
        if args:
            self.usage()
        self.access_gate()
        refusal = self.sim.faults().get("access-check")
        if refusal:
            die(f"userdata {refusal}")
        for name in ("opendot", "opendot.before.tar", "opendot.before.tar.new", "techo5-linux", "techo5-linux.new"):
            if present(self.user / name):
                die(f"userdata already holds {name}")
        self.rest()
        say("VERIFIED userdata has no opendot and no techo5-linux")

    def access(self, *args):
        if args and args[0] == "check":
            return self.access_check(*args[1:])
        undo = bool(args) and args[0] == "undo"
        if undo:
            args = args[1:]
        if len(args) != 1:
            self.usage()
        folder = args[0][:-1] if args[0].endswith("/") else args[0]
        names = self.access_gate(folder)
        if undo:
            return self.access_undo(folder, names)
        before = self.rest()
        held, made = self.user / "techo5-linux", self.user / "techo5-linux.new"
        there = present(held)
        if there:
            if not (self.matches(folder, names) and self.modes(names)):
                die("userdata already has a techo5-linux, and it does not hold exactly these files with their modes and owner")
            say("userdata/techo5-linux already holds these files, not written again")
        shutil.rmtree(made, ignore_errors=True)
        if not there:
            self.write_access(folder, names)
        if not (self.matches(folder, names) and self.modes(names)):
            die(f"userdata/techo5-linux differs from {folder}", "FAILED")
        for name in names:
            say(f"VERIFIED userdata/techo5-linux/{access_path(name)}")
        if self.rest() != before:
            die("userdata changed outside techo5-linux", "FAILED")
        say("VERIFIED the rest of userdata unchanged")

    def not_authorized(self, stage):
        if not os.path.isdir(f"{stage}/ota"):
            return
        for name in ("techo5-linux/authorized_keys", "techo5-linux/ssh/authorized_keys", "misc/echolocal/ssh/authorized_keys"):
            listing = self.user / name
            if not listing.is_file():
                continue
            for key in ("install", "control"):
                if Path(f"{stage}/ota/{key}.pub").read_bytes().split()[1] in listing.read_bytes():
                    die(f"{key}.pub is already in {name}")

    def provision(self, *args):
        if len(args) != 2:
            self.usage()
        stage = args[0][:-1] if args[0].endswith("/") else args[0]
        backup = args[1]
        if self.state.exists():
            die("a rollback is in progress")
        self.ubi_gate()
        self.unit_gate()
        self.userdata_gate()
        check_stage(stage)
        self.not_authorized(stage)
        user = self.user
        if (user / "opendot").is_symlink():
            die("userdata/opendot is a symbolic link")
        if present(user / "opendot") and not (user / "opendot").is_dir():
            die("userdata/opendot is not a directory")
        if not (user / "techo5-linux").is_dir():
            die("userdata has no techo5-linux")
        before = snapshot(user / "techo5-linux")
        if self.first_backup():
            if present(backup):
                if Path(backup).read_bytes() != self.baseline_file.read_bytes():
                    die(f"{backup} is not the first backup, fetch that one with: opendot-flash baseline NEW_BACKUP_TAR")
            else:
                self.copy_out(backup)
            say("an earlier provision may have changed userdata/opendot, the first backup is kept and no other is made")
        else:
            if present(backup):
                die(f"{backup} already exists")
            if (user / "opendot").is_dir():
                subprocess.run(["tar", "-cf", backup, "-C", user, "opendot"], check=True, env={**os.environ, "COPYFILE_DISABLE": "1"})
            else:
                Path(backup).write_bytes(bytes(1024))
            shutil.copyfile(backup, self.baseline_file)
            say(f"saved the first backup of userdata/opendot, also on userdata: SHA-256 {sha(Path(backup).read_bytes())} {backup}")
        (user / "opendot").mkdir(exist_ok=True)
        (user / "opendot").chmod(0o700)
        names = [name for name in ("api.key", "ha-ca.pem", "name", "satellite.args") if os.path.isfile(f"{stage}/{name}")]
        ota = os.path.isdir(f"{stage}/ota")
        files = [(f"{stage}/{name}", user / "opendot" / name) for name in names]
        if ota:
            shutil.rmtree(user / "opendot/ota.new", ignore_errors=True)
            (user / "opendot/ota.new").mkdir(mode=0o700)
            files += [(f"{stage}/ota/{name}", user / "opendot/ota.new" / name) for name in OTA]
        at = names.index("name") if "name" in names else 0
        for index, (source, target) in enumerate(files):
            new = Path(f"{target}.new")
            if index == at and self.sim.take_fault("provision"):
                new.write_bytes(b"")
                self.sim.power()
                sys.exit(1)
            new.write_bytes(Path(source).read_bytes())
            new.chmod(0o600)
            new.rename(target)
        if ota:
            shutil.rmtree(user / "opendot/ota", ignore_errors=True)
            (user / "opendot/ota.new").rename(user / "opendot/ota")
        for name in names:
            say(f"VERIFIED userdata/opendot/{name}")
        if ota:
            for name in OTA:
                say(f"VERIFIED userdata/opendot/ota/{name}")
        if snapshot(user / "techo5-linux") != before:
            die("techo5-linux changed", "FAILED")
        say("VERIFIED techo5-linux unchanged")

    def baseline(self, *args):
        if len(args) != 1:
            self.usage()
        path = args[0]
        if present(path):
            die(f"{path} already exists")
        self.ubi_gate()
        if not self.first_backup():
            die("userdata holds no first backup, provision has changed nothing")
        self.copy_out(path)


def installed(sim):
    path = sim.base / "running.json"
    current = (sim.root / "proc/sys/kernel/random/boot_id").read_text().strip()
    last = json.loads(path.read_text()) if path.exists() else {}
    if last.get("trial") and last.get("boot") == current and last.get("seen") and not last.get("held") and not sim.take_fault("no-return"):
        sim.power()
        current = (sim.root / "proc/sys/kernel/random/boot_id").read_text().strip()
    if last.get("boot") == current:
        return last
    asked = sim.base / "trial"
    trial = asked.read_text() if asked.exists() else None
    asked.unlink(missing_ok=True)
    misc = sim.content("misc") or b""
    first = sorted(FACTORY_LOADERS, key=lambda name: -(misc[0x365 + "ab".index(name[-1])] & 15))
    flash = FactoryFlash(sim)
    running = next((name for name in first if flash.sound(name)), None)
    if not running:
        sys.exit("DEAD no U-Boot")
    with contextlib.redirect_stdout(io.StringIO()):
        stamp = Container(running, sim.content(running)).stamp
    if not stamp:
        sys.exit("DEAD the factory system, not OpenDot")
    found = flash.cache()[1]
    slot = found["active"] if found else "a"
    reason = "normal" if found else "no-record"
    if trial and found and trial in found["bootable"]:
        slot, reason = trial, "trial"
    else:
        trial = None
    if not flash.fit(f"boot_{slot}") or not flash.build(slot) or (found and flash.build(slot) != found[slot]):
        sys.exit(f"DEAD slot {slot}")
    return {"boot": current, "slot": slot, "reason": reason, "trial": bool(trial), "uboot": stamp["id"], "seq": found["seq"] if found else 0}


def report(sim, nonce):
    state = installed(sim)
    image = sim.content(f"boot_{state['slot']}")
    fit = sha(image[: struct.unpack(">I", image[4:8])[0]])
    stored = sim.base / "userdata/techo5-linux/wlan-mac"
    mac = (stored if stored.exists() else sim.base / "mac").read_text().strip().lower()
    word = lambda value: value.encode().hex() + "00"
    body = (
        f"{nonce} slot={word(state['slot'])} reason={word(state['reason'])} trial={int(state['trial']):08x} seq={state['seq']:08x} "
        f"fit={fit} uboot={word(state['uboot'])} boot={state['boot']} up=61 mac={sha((nonce + mac).encode())}"
    )
    (sim.base / "running.json").write_text(json.dumps({**state, "seen": True}))
    print(f"OPENDOT-REPORT 1 {body} sum={sha(body.encode())[:8]}")


def start(sim):
    try:
        state = installed(sim)
    except SystemExit as stop:
        original = str(stop.code).startswith("DEAD the factory system")
        if original:
            leave_trace(sim)
        print("original" if original else str(stop.code).replace("DEAD", "dead", 1))
        return
    (sim.base / "running.json").write_text(json.dumps({**state, "held": True}))
    print(f"opendot {state['slot']} {state['reason']}")


def leave_trace(sim):
    if sim.torn("userdata"):
        return
    current = (sim.root / "proc/sys/kernel/random/boot_id").read_text().strip().encode()
    with (sim.vol / "userdata").open("r+b") as volume:
        volume.seek(LEB)
        volume.write(current)
    write_ubi(sim)


def dry_run(sim):
    flash = FactoryFlash(sim)
    found = flash.cache()[1]
    slot = found["active"] if found else "a"
    image = sim.content(f"boot_{slot}")
    whole = image is not None and quiet(fdt_header, "boot", image) is None and flash.build(slot) is not None
    good = whole and (not found or flash.build(slot) == found[slot])
    print(f"slot={slot},act=BOOT,rec={found['seq'] if found else 'none'},fc=0,fit={'ok' if good else 'bad'}")


def try_a(sim):
    installed(sim)
    if not sim.take_fault("no-trial"):
        (sim.base / "trial").write_text("a")
        sim.power()


def shell(sim):
    while (sim.base / "down").exists():
        time.sleep(0.01)
    master, slave = pty.openpty()
    environment = {
        "PATH": f"{sim.root}/bin", "OD1_HOST_PATH": os.environ["PATH"], "OD1_ROOT": str(sim.root), "PS1": PROMPT.decode(), "TERM": "vt100", "HOME": "/", "LC_ALL": "C",
    }
    real = os.environ.get("OPENDOT_BUSYBOX") or shutil.which("busybox")
    command = [real, "ash", "-i"] if real else [shutil.which("dash") or "/bin/sh", "-i", "+m"]
    child = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave, env=environment, cwd=sim.root, start_new_session=True, preexec_fn=lambda: __import__("fcntl").ioctl(0, termios.TIOCSCTTY, 0))
    os.close(slave)
    return master, child


def current(sim):
    try:
        return (sim.base / "generation").read_text()
    except FileNotFoundError:
        return None


def pump(sim, source, sink):
    master, child = shell(sim)
    os.set_blocking(master, False)
    os.set_blocking(sink, False)
    generation = current(sim)
    pending = b""
    answer = b""
    greeting = b""
    prompt = False
    try:
        while child.poll() is None and current(sim) == generation:
            wanted = ([master] if pending and prompt else []) + ([sink] if answer else [])
            ready, writable, _ = select.select([master, source], wanted, [], 0.2)
            if master in ready:
                try:
                    data = os.read(master, 65536)
                except BlockingIOError:
                    data = b""
                except OSError:
                    break
                if not prompt:
                    greeting += data
                    prompt = PROMPT in greeting
                if current(sim) != generation:
                    break
                answer += data
            if source in ready and len(pending) < 65536:
                try:
                    data = os.read(source, 65536)
                except OSError:
                    break
                if not data:
                    break
                pending += data
            if master in writable:
                with contextlib.suppress(BlockingIOError):
                    pending = pending[os.write(master, pending[:1024]):]
            if answer:
                with contextlib.suppress(BlockingIOError):
                    answer = answer[os.write(sink, answer[:4096]):]
    finally:
        os.killpg(child.pid, signal.SIGHUP) if child.poll() is None else None
        os.close(master)
        time.sleep(0.05)
        if child.poll() is None:
            child.kill()


def bridge(sim):
    outer, slave = pty.openpty()
    tty.setraw(slave)
    path = os.ttyname(slave)
    os.chmod(path, stat.S_IRUSR | stat.S_IWUSR)
    print(path, flush=True)
    pump(sim, outer, outer)


def main():
    command, base, *rest = sys.argv[1:]
    if command == "fixtures":
        fixtures(base, rest[0] if rest else None)
        return
    if command == "init":
        init(base, rest[0] if rest else None)
        return
    if command == "factory":
        factory(base, *rest)
        return
    if command == "remake":
        remake(base, *rest)
        return
    sim = Sim(base)
    if command == "flash":
        (FactoryFlash if sim.factory() else Flash)(sim).main(*rest)
    elif command == "ubiattach":
        sim.attach()
    elif command == "ubidetach":
        sim.detach()
    elif command == "power":
        sim.power()
    elif command == "cut":
        if sim.take_fault(rest[0]):
            sim.power()
            sys.exit(1)
    elif command == "boot":
        report(sim, *rest) if sim.factory() else boot(sim, *rest)
    elif command == "start":
        start(sim)
    elif command == "dry-run":
        dry_run(sim)
    elif command == "try-a":
        try_a(sim)
    elif command == "serial":
        pump(sim, 0, 1)
    elif command == "pty":
        bridge(sim)
    else:
        {"ubiupdatevol": ubiupdatevol, "nanddump": nanddump}[command](sim, *rest)


main()

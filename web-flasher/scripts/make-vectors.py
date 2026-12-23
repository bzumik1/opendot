#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import hashlib
import json
import struct
import sys
import zlib

LEB = 258048
MAGIC = 0x5242444F


def filler(total, mul, add):
    return bytes((i * mul + add) & 255 for i in range(total))


def squashfs(used, total, mul, add):
    body = bytearray(filler(used, mul, add))
    body[0:4] = b"hsqs"
    body[40:48] = struct.pack("<Q", used)
    return bytes(body) + b"\xff" * (total - used)


def build_id(data):
    used = (struct.unpack_from("<Q", data, 40)[0] + 4095) // 4096 * 4096
    return hashlib.sha256(data[:used]).digest()[:8]


def record(seq, active, flags, max_fail, commit, build_a, build_b):
    body = struct.pack("<IHHIBBBxQ8s8s20x", MAGIC, 1, 64, seq, "ab".index(active), flags, max_fail, commit, build_a, build_b)
    return body + struct.pack("<I", zlib.crc32(body))


def image(copy):
    return copy.ljust(LEB, b"\xff") * 2


def fdt(properties):
    strings = b""
    offsets = {}
    structure = struct.pack(">I", 1) + b"\0\0\0\0"
    for name, value in properties:
        if name not in offsets:
            offsets[name] = len(strings)
            strings += name.encode() + b"\0"
        structure += struct.pack(">III", 3, len(value), offsets[name]) + value + b"\0" * (-len(value) % 4)
    structure += struct.pack(">I", 2) + struct.pack(">I", 9)
    header_size = 40
    off_struct = header_size
    off_strings = off_struct + len(structure)
    total = off_strings + len(strings)
    header = struct.pack(">IIIIIIIIII", 0xD00DFEED, total, off_struct, off_strings, 0, 17, 16, 0, len(strings), len(structure))
    return header + structure + strings


def report(nonce, fields):
    body = f"{nonce} " + " ".join(f"{k}={v}" for k, v in fields)
    sum8 = hashlib.sha256(body.encode()).hexdigest()[:8]
    return f"OPENDOT-REPORT 1 {body} sum={sum8}"


def checksum(data):
    return sum(data) & 255


def wifi(ssid, password):
    payload = bytes([len(ssid)]) + ssid + bytes([len(password)]) + password
    body = bytes([1, len(payload)]) + payload
    return body + bytes([checksum(body)])


def main():
    out = {"version": 1}
    golden = record(7, "b", 7, 3, 0x6766E400, bytes.fromhex("6745230100000000"), bytes.fromhex("efcdab8900000000"))
    out["slotRecord"] = [
        {
            "name": "bootctl-golden",
            "seq": 7,
            "active": "b",
            "flags": 7,
            "maxFail": 3,
            "commitTime": "0x6766e400",
            "buildA": "6745230100000000",
            "buildB": "efcdab8900000000",
            "hex": golden.hex(),
        }
    ]
    builds = []
    for used, total, mul, add in ((96, 4096, 7, 3), (5000, 8192, 13, 1), (4096, 4096, 5, 9)):
        data = squashfs(used, total, mul, add)
        builds.append({"used": used, "total": total, "mul": mul, "add": add, "buildId": build_id(data).hex(), "sha256": hashlib.sha256(data).hexdigest()})
    out["buildIds"] = builds
    systems = {"a": squashfs(5000, 8192, 13, 1), "b": squashfs(96, 4096, 7, 3)}
    records = []
    for seq, active, bootable in ((1, "a", "a"), (5, "b", "ab"), (4294967294, "a", "ab"), (1001, "b", "b")):
        flags = 4 | sum({"a": 1, "b": 2}[slot] for slot in bootable)
        ids = {slot: build_id(systems[slot]) for slot in bootable}
        copy = record(seq, active, flags, 3, 0, ids.get("a", bytes(8)), ids.get("b", bytes(8)))
        full = image(copy)
        records.append(
            {
                "seq": seq,
                "active": active,
                "bootable": bootable,
                "flags": flags,
                "buildA": ids.get("a", bytes(8)).hex(),
                "buildB": ids.get("b", bytes(8)).hex(),
                "record": copy.hex(),
                "imageSha256": hashlib.sha256(full).hexdigest(),
            }
        )
    out["records"] = records
    props = [("anti-rollback-version", struct.pack(">I", 2)), ("description", b"opendot\0"), ("data", bytes(range(7)))]
    blob = fdt(props)
    out["fdt"] = [
        {
            "name": "flat",
            "hex": blob.hex(),
            "properties": [{"path": "/", "name": n, "valueHex": v.hex()} for n, v in props],
            "antiRollback": [2],
        }
    ]
    out["od1"] = []
    for args in ("hello", "stat run/od1/files/a 4096", "put x 0 262144 " + "ab" * 32):
        out["od1"].append({"args": args, "sum": hashlib.sha256(args.encode()).hexdigest()[:8]})
    out["wifi"] = [
        {"ssid": "Home", "password": "correct horse", "packet": wifi(b"Home", b"correct horse").hex()},
        {"ssid": "x" * 32, "password": "p" * 63, "packet": wifi(b"x" * 32, b"p" * 63).hex()},
    ]
    nonce = "0123456789abcdef"
    fields = [
        ("slot", "61"),
        ("reason", "6e6f726d616c00"),
        ("trial", "00000000"),
        ("seq", "00000007"),
        ("fit", "ab" * 32),
        ("uboot", "none"),
        ("boot", "11111111-2222-3333-4444-555555555555"),
        ("up", "42"),
        ("mac", "cd" * 32),
    ]
    stamped = [(name, ("cd" * 32).encode().hex() + "00") if name == "uboot" else (name, value) for name, value in fields]
    out["reports"] = [
        {
            "nonce": nonce,
            "line": report(nonce, line),
            "slot": "a",
            "reason": "normal",
            "trial": 0,
            "seq": 7,
            "fit": "ab" * 32,
            "uboot": uboot,
            "boot": "11111111-2222-3333-4444-555555555555",
            "up": 42,
            "mac": "cd" * 32,
        }
        for line, uboot in ((fields, None), (stamped, "cd" * 32))
    ]
    out["ubiCrc"] = []
    for data in (b"", b"123456789", bytes(range(60))):
        out["ubiCrc"].append({"hex": data.hex(), "crc": f"{(zlib.crc32(data) ^ 0xFFFFFFFF) & 0xFFFFFFFF:08x}"})
    json.dump(out, sys.stdout, indent=2)
    sys.stdout.write("\n")


main()

#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import base64
import hashlib
import io
from pathlib import Path
import struct
import sys
import tarfile
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from make_record import LEB, build_id, image, record

UBOOT = 4 * LEB
LOAD = 0x44E00000
STAMP = b"OpenDot U-Boot 1"
STAMP_AT = 2048


def noise(name, size):
    return hashlib.shake_256(name.encode()).digest(size)


def fdt(tree, size):
    strings, names, body = bytearray(), {}, bytearray()

    def padded(data):
        return data + bytes(-len(data) % 4)

    def node(name, content):
        body.extend(struct.pack(">I", 1) + padded(name.encode() + b"\0"))
        for key, value in content:
            if isinstance(value, list):
                node(key, value)
                continue
            if key not in names:
                names[key] = len(strings)
                strings.extend(key.encode() + b"\0")
            body.extend(struct.pack(">III", 3, len(value), names[key]) + padded(value))
        body.extend(struct.pack(">I", 2))

    node("", tree)
    body.extend(struct.pack(">I", 9))
    end = 56 + len(body) + len(strings)
    total = size or end
    header = struct.pack(">10I", 0xD00DFEED, total, 56, 56 + len(body), 40, 17, 16, 0, len(strings), len(body))
    return (header + bytes(16) + bytes(body) + bytes(strings)).ljust(total, b"\0")


def u32(value):
    return struct.pack(">I", value)


def fit(name, size):
    image = [("data", noise(name, size - 1024)), ("arch", b"arm64\0"), ("compression", b"gzip\0")]
    return fdt([("images", [("kernel-1", image)]),
                ("configurations", [("default", b"conf-1\0"), ("conf-1", [("kernel", b"kernel-1\0")])])], size)


def digest(kind, data):
    if kind == "crc32":
        return u32(zlib.crc32(data))
    return hashlib.new(kind, data).digest()


def container(name, configurations=(("conf-1", 2),), image=(), length=4, extra=(), data=None, hashes=("sha256",), spoilt=0, system=b"linux\0"):
    data = noise(name, 700001) if data is None else data
    values = [bytes([value[0] ^ spoilt]) + value[1:] for value in (digest(kind, data) for kind in hashes)]
    kernel = [("description", b"fixture\0"), ("data", data), ("arch", b"arm64\0"), ("os", system),
              ("compression", b"none\0"), ("load", u32(LOAD)), ("entry", u32(LOAD)), *image,
              *((f"hash-{number}", [("value", value), ("algo", kind.encode() + b"\0")])
                for number, (kind, value) in enumerate(zip(hashes, values), 1))]
    parts = [("default", b"conf-1\0")]
    for label, version in configurations:
        declared = [] if version is None else [("anti-rollback-version", u32(version).rjust(length, b"\0"))]
        parts.append((label, [("description", b"fixture\0"), ("kernel", b"kernel-1\0"), *declared, *extra]))
    return fdt([("timestamp", u32(1700000000)), ("images", [("kernel-1", kernel)]), ("configurations", parts)], 0)


def packed(data):
    return data.ljust(UBOOT, b"\0")


def loader(build, slot, sequence=5, label=b"0.5.0", change=b"", number=None, magic=b"ARM\x64", branch=0x14000400):
    data = bytearray(noise(build, 700004))
    data[:4] = struct.pack("<I", branch)
    data[56:60] = magic
    data[64:72] = struct.pack("<Q", LOAD)
    data[STAMP_AT:STAMP_AT + 64] = struct.pack("<16sI", STAMP, sequence) + slot + label.ljust(11, b"\0") + bytes(32)
    if change:
        data[4096:4096 + len(change)] = change
    data[STAMP_AT + 32:STAMP_AT + 64] = number or hashlib.sha256(data).digest()
    return bytes(data)


def half(build, slot, configurations=(("conf-1", 2),), image=(), extra=(), hashes=("sha256",), spoilt=0, system=b"linux\0", **stamp):
    return packed(container(build, configurations, image, extra=extra, hashes=hashes, spoilt=spoilt, system=system,
                            data=loader(build, slot, **stamp)))


def broken(data):
    changed = bytearray(data)
    changed[data.index(STAMP) - 1] ^= 1
    return bytes(changed)


def pairs():
    three = ("sha256", "sha1", "crc32")
    return {
        "pair-a": half("pair", b"a"), "pair-b": half("pair", b"b"),
        "older-a": half("older", b"a", sequence=4, label=b"0123456789a", hashes=three),
        "older-b": half("older", b"b", sequence=4, label=b"0123456789a", hashes=three),
        "installed-a": half("pair", b"a", system=b"u-boot\0"), "installed-b": half("pair", b"b", system=b"u-boot\0"),
        "other-b": half("other", b"b"), "later-b": half("pair", b"b", sequence=6), "label-b": half("pair", b"b", label=b"0.5.1"),
    }


def stamped():
    nested = [("value", digest("sha256", loader("pair", b"a"))), ("algo", b"sha256\0"), ("inner", [("note", b"x\0")])]
    return {
        "stamp-v3": half("pair", b"a", (("conf-1", 3),)),
        "stamp-letter": half("pair", b"c"),
        "stamp-zero": half("pair", b"a", sequence=0),
        "stamp-label": half("pair", b"a", label=b"0.5\0x"),
        "stamp-no-label": half("pair", b"a", label=b""),
        "stamp-id": half("pair", b"a", number=noise("id", 32)),
        "stamp-twice": half("pair", b"a", change=STAMP),
        "stamp-hash": half("pair", b"a", spoilt=1),
        "stamp-broken": broken(half("pair", b"a")),
        "stamp-no-hash": half("pair", b"a", hashes=()),
        "stamp-outside": packed(container("outside", image=[("note", b"x" + STAMP + b"\0")],
                                          data=loader("outside", b"a").replace(STAMP, bytes(16)))),
        "stamp-second": half("pair", b"a", (("conf-1", 2), ("conf-2", 2))),
        "stamp-fdt": half("pair", b"a", extra=[("fdt", b"fdt-1\0")]),
        "stamp-image": half("pair", b"a", magic=b"ARMx"),
        "stamp-offset": half("pair", b"a", image=[("data-offset", u32(0))]),
        "stamp-position": half("pair", b"a", image=[("data-position", u32(0))]),
        "stamp-size": half("pair", b"a", image=[("data-size", u32(700004))]),
        "stamp-elsewhere": half("pair", b"a", image=[("anti-rollback-version", u32(2))]),
        "stamp-md5": half("pair", b"a", hashes=("sha256", "md5")),
        "stamp-nested": half("pair", b"a", image=[("hash-0", nested)]),
        "stamp-same-node": half("pair", b"a", image=[("hash-1", nested[:2])]),
        "stamp-same-property": half("pair", b"a", image=[("description", b"other\0")]),
        "stamp-no-branch": half("pair", b"a", branch=0xD503201F),
        "stamp-near-branch": half("pair", b"a", branch=0x14000011),
        "stamp-far-branch": half("pair", b"a", branch=0x14000000 | 700004 // 4),
        "stamp-back-branch": half("pair", b"a", branch=0x17FFFFFF),
    }


def misc():
    data = bytearray(noise("misc", 8192))
    data[0x360:0x368] = bytes.fromhex("0041424201") + bytes((0x8F, 0x8E, 0))
    return bytes(data).ljust(LEB, b"\xff")


def containers():
    good = container("uboot-new")
    return {
        "uboot-v1": packed(container("v1", (("conf-1", 1),))),
        "uboot-v3": packed(container("v3", (("conf-1", 3),))),
        "uboot-v258": packed(container("v258", (("conf-1", 258),))),
        "uboot-no-version": packed(container("none", (("conf-1", None),))),
        "uboot-version-in-image": packed(container("image", (("conf-1", None),), [("anti-rollback-version", u32(2))])),
        "uboot-second-v3": packed(container("second", (("conf-1", 2), ("conf-2", 3)))),
        "uboot-second-none": packed(container("half", (("conf-1", 2), ("conf-2", None)))),
        "uboot-image-v3": packed(container("both", image=[("anti-rollback-version", u32(3))])),
        "uboot-other-name": packed(container("name", (("conf-2", 2),))),
        "uboot-long-version": packed(container("long", length=8)),
        "uboot-twice": packed(container("twice", extra=[("anti-rollback-version", u32(3))])),
        "uboot-late": packed(container("late", (("conf-1", None),), extra=[("signature-1", [("algo", b"fixture\0")]),
                                                                            ("anti-rollback-version", u32(2))])),
        "uboot-behind": good.ljust(UBOOT - 1, b"\0") + b"x",
        "uboot-cut": good[:4] + u32(UBOOT + 4) + packed(good)[8:],
        "uboot-structure": packed(good[:36] + u32(struct.unpack_from(">I", good, 36)[0] - 4) + good[40:]),
        "uboot-hash": packed(container("hash", spoilt=1)),
        "uboot-noise": bytes.fromhex("d00dfeed") + noise("noise", UBOOT - 4),
    }


def system(name, size):
    data = bytearray(noise(name, size))
    data[:4] = b"hsqs"
    struct.pack_into("<Q", data, 40, size - 1000)
    return bytes(data)


def ssh_key(name):
    blob = struct.pack(">I", 11) + b"ssh-ed25519" + struct.pack(">I", 32) + noise(name, 32)
    return b"ssh-ed25519 " + base64.b64encode(blob) + b"\n"


def access_files():
    mac = bytes([2]) + noise("wlan-mac", 5)
    return {
        "wpa_supplicant.conf": b'ctrl_interface=/var/run/wpa_supplicant\nnetwork={\n\tssid="fixture"\n\tpsk="fixture-passphrase"\n}\n',
        "authorized_keys": ssh_key("access-1") + ssh_key("access-2"),
        "dropbear_ed25519_host_key": struct.pack(">I", 11) + b"ssh-ed25519" + struct.pack(">I", 64) + noise("host-key", 64),
        "wlan-mac": (":".join(f"{byte:02x}" for byte in mac) + "\n").encode(),
    }


def stage(directory, **changes):
    files = {
        "api.key": base64.b64encode(noise("api", 32)) + b"\n",
        "ha-ca.pem": b"fixture certificate\n",
        "name": b"opendot-fixture\n",
        "satellite.args": b"--fixture\n",
        "ota/device.seed": noise("seed", 32),
        "ota/approver.pub": noise("approver", 32).hex().encode() + b"\n",
        "ota/controller.pub": noise("controller", 32).hex().encode() + b"\n",
        "ota/install.pub": ssh_key("install"),
        "ota/control.pub": ssh_key("control"),
    }
    files.update(changes)
    for name, data in files.items():
        path = directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)


def userdata(path):
    files = {
        "techo5-linux/authorized_keys": ssh_key("bench") + ssh_key("revoked"),
        "misc/echolocal/ssh/authorized_keys": ssh_key("misc"),
        "techo5-linux/network.conf": b"fixture network\n",
        "techo5-linux/dropbear/dropbear_ed25519_host_key": noise("host", 83),
        "opendot/api.key": b"old fixture key\n",
    }
    with tarfile.open(path, "w", format=tarfile.USTAR_FORMAT) as archive:
        for name in ("techo5-linux", "techo5-linux/dropbear", "misc", "misc/echolocal", "misc/echolocal/ssh", "opendot"):
            entry = tarfile.TarInfo(name)
            entry.type, entry.mode, entry.mtime = tarfile.DIRTYPE, 0o700, 1700000000
            archive.addfile(entry)
        for name, data in files.items():
            entry = tarfile.TarInfo(name)
            entry.size, entry.mode, entry.mtime = len(data), 0o600, 1700000000
            archive.addfile(entry, io.BytesIO(data))


def main():
    if len(sys.argv) != 3:
        sys.exit(f"usage: {sys.argv[0]} SYSTEM.sqfs OUT_DIR")
    out = Path(sys.argv[2])
    out.mkdir(parents=True)
    real = Path(sys.argv[1]).read_bytes()
    files = {
        "uboot-old": packed(container("uboot-old")), "uboot-new": packed(container("uboot-new")),
        "uboot-bare": container("uboot-bare"), **containers(),
        **pairs(), **stamped(), "pair-a-broken": broken(half("pair", b"a")), "pair-b-broken": broken(half("pair", b"b")),
        "misc-settled": misc(),
        "fit-old": fit("fit-old", 5697536), "fit-a": fit("fit-a", 6100000), "fit-b": fit("fit-b", 6200001),
        "system-old-a": system("system-old-a", 5 * LEB), "system-old-b": system("system-old-b", 3 * LEB + 4096),
        "system-a": real, "system-b": system("system-b", 9 * LEB + 8192), "tiny": b"tiny",
        "fit-cut": fit("fit-cut", 6200001)[:6000000],
        "empty.tar": bytes(1024),
    }
    ids = {name: build_id(data) for name, data in files.items() if name.startswith("system")}
    files.update({"system-cut": files["system-b"][:8 * LEB], "system-noise": noise("system-noise", 100000)})
    low = record(8, "b", "b", {"b": ids["system-b"]})
    good = record(9, "b", "b", {"b": ids["system-b"]})
    files.update({
        "cache-old": image(record(7, "a", "ab", {"a": bytes(8), "b": bytes(8)})) + noise("cache", 18 * LEB),
        "record-first": image(record(8, "a", "ab", {"a": ids["system-old-a"], "b": ids["system-b"]})),
        "record-low": image(low), "record-b": image(good),
        "record-ab": image(record(10, "b", "ab", {"a": ids["system-a"], "b": ids["system-b"]})),
        "record-late": image(record(11, "b", "b", {"b": ids["system-b"]})),
        "record-torn": good.ljust(LEB, b"\xff") + low.ljust(LEB, b"\xff"),
        "record-crc": image(good[:-1] + bytes([good[-1] ^ 1])),
        "record-old-a": image(record(11, "a", "a", {"a": ids["system-old-a"]})),
        "record-old-b": image(record(11, "b", "b", {"b": ids["system-old-b"]})),
    })
    files.update({
        "factory-uboot-a": packed(container("factory-uboot-a")),
        "factory-uboot-b": packed(container("factory-uboot-b", hashes=("sha1",))),
        "factory-boot-a": fit("factory-boot-a", 4000000), "factory-boot-b": fit("factory-boot-b", 4100000),
        "factory-cache": noise("factory-cache", 5 * LEB), "factory-noise": noise("factory-noise", 1 << 20),
        "factory-record-b": image(record(1, "b", "b", {"b": ids["system-b"]})),
        "factory-record-ab": image(record(2, "b", "ab", {"a": ids["system-a"], "b": ids["system-b"]})),
    })
    for name, data in files.items():
        (out / name).write_bytes(data)
    for folder, changes in (("access", {}), ("access-other", {"authorized_keys": ssh_key("access-3")}),
                            ("access-foreign", {"known_hosts": b"fixture\n"})):
        (out / folder).mkdir()
        for name, data in {**access_files(), **changes}.items():
            (out / folder / name).write_bytes(data)
    stage(out / "stage")
    stage(out / "stage-foreign", wlan=b"x")
    stage(out / "stage-same-key", **{"ota/control.pub": ssh_key("install")})
    stage(out / "stage-bad-name", name=b"Echo Dot\n")
    stage(out / "stage-authorized", **{"ota/control.pub": ssh_key("revoked")})
    stage(out / "stage-authorized-misc", **{"ota/install.pub": ssh_key("misc")})
    stage(out / "stage-output", **{"satellite.args": b"--output\nspeaker\n"})
    stage(out / "stage-output-equals", **{"satellite.args": b"--fixture\n--output=simulated\n"})
    stage(out / "stage-ceiling", **{"satellite.args": b"--speaker-ceiling-dbfs\n-30\n"})
    userdata(out / "userdata-old.tar")


if __name__ == "__main__":
    main()

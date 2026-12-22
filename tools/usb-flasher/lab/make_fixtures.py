#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import base64
import hashlib
import io
from pathlib import Path
import struct
import sys
import tarfile

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from make_record import LEB, build_id, image, record

UBOOT = 4 * LEB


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


def container(name, configurations=(("conf-1", 2),), image=(), length=4, extra=()):
    kernel = [("description", b"fixture\0"), ("data", noise(name, 700001)), ("arch", b"arm64\0"),
              ("compression", b"none\0"), ("load", u32(0x44E00000)), ("entry", u32(0x44E00000)), *image,
              ("hash-1", [("algo", b"sha256\0"), ("value", noise(name + " hash", 32))])]
    parts = [("default", b"conf-1\0")]
    for label, version in configurations:
        declared = [] if version is None else [("anti-rollback-version", u32(version).rjust(length, b"\0"))]
        parts.append((label, [("description", b"fixture\0"), ("kernel", b"kernel-1\0"), *declared, *extra]))
    return fdt([("timestamp", u32(1700000000)), ("images", [("kernel-1", kernel)]), ("configurations", parts)], 0)


def packed(data):
    return data.ljust(UBOOT, b"\0")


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
    for name, data in files.items():
        (out / name).write_bytes(data)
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

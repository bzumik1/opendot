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


def fit(name, size):
    return bytes.fromhex("d00dfeed") + noise(name, size - 4)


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
        "uboot-old": fit("uboot-old", UBOOT), "uboot-new": fit("uboot-new", UBOOT),
        "uboot-bare": fit("uboot-bare", 700000),
        "fit-old": fit("fit-old", 5697536), "fit-a": fit("fit-a", 6100000), "fit-b": fit("fit-b", 6200001),
        "system-old-a": system("system-old-a", 5 * LEB), "system-old-b": system("system-old-b", 3 * LEB + 4096),
        "system-a": real, "system-b": system("system-b", 9 * LEB + 8192), "tiny": b"tiny",
    }
    ids = {name: build_id(data) for name, data in files.items() if name.startswith("system")}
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
    userdata(out / "userdata-old.tar")


if __name__ == "__main__":
    main()

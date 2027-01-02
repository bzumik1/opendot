#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import stat
import struct
import subprocess
import sys
import tempfile
import zlib

HERE = Path(__file__).resolve().parent
RAM_FIT = runpy.run_path(str(HERE.parent / "check-ram-audio-fit.py"))
require, read, payload = (RAM_FIT[name] for name in ("require", "read", "payload"))
FIT_LIMIT, IMAGE_LIMIT = RAM_FIT["LIMIT"], RAM_FIT["MAX_IMAGE"]
MTD_TOOLS = ("ubiupdatevol", "ubidetach", "ubinfo", "nanddump", "nandwrite", "flash_erase")
BASE_TOOLS = ("bin/busybox", "usr/sbin/ubiattach", "lib/ld-musl-aarch64.so.1")
OFFERED = json.loads((HERE.parents[1] / "web-flasher/shared/echo-commands.json").read_text())
PARTITIONS = 8
NO_DEADMAN = b'log "no deadman, the watchdog is fed until a reset"\n'


def entries(archive):
    found, offset = {}, 0
    while True:
        header = archive[offset:offset + 110]
        require(header[:6] == b"070701" and len(header) == 110, "the initramfs is not a newc archive")
        require(re.fullmatch(rb"[0-9a-fA-F]{104}", header[6:]), "a damaged initramfs header")
        field = [int(header[6 + 8 * index:14 + 8 * index], 16) for index in range(13)]
        start = offset + 110
        name = archive[start:start + field[11]]
        require(name[-1:] == b"\0" and name.count(b"\0") == 1, "a damaged name in the initramfs")
        name = name[:-1].decode("ascii")
        start = (start + field[11] + 3) // 4 * 4
        data = archive[start:start + field[6]]
        require(len(data) == field[6], f"{name} is cut")
        offset = (start + field[6] + 3) // 4 * 4
        if name == "TRAILER!!!":
            require(not archive[offset:].strip(b"\0"), "there is data behind the initramfs")
            return found
        name = name.lstrip("/")
        require(name not in found, f"{name} is twice in the initramfs")
        require(field[2] == field[3] == 0, f"{name} does not belong to root")
        found[name] = (field[1], data)


def base_archive(image):
    magic, found, offset = bytes.fromhex("28b52ffd"), [], 0
    while (offset := image.find(magic, offset)) >= 0:
        result = subprocess.run(["zstd", "-q", "-d", "-c"], input=image[offset:], check=False,
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        if result.stdout[:6] == b"070701":
            found.append(result.stdout)
        offset += 4
    require(len(found) == 1, f"{len(found)} initramfs archives in the kernel instead of one")
    return found[0]


def elf(name, data, static):
    require(data[:7] == b"\x7fELF\x02\x01\x01", f"{name} is not a little-endian ELF64")
    kind, machine = struct.unpack_from("<HH", data, 16)
    require(machine == 183, f"{name} is not AArch64")
    table, = struct.unpack_from("<Q", data, 32)
    size, count = struct.unpack_from("<HH", data, 54)
    require(table + size * count <= len(data), f"{name} is cut in its program headers")
    kinds = [struct.unpack_from("<I", data, table + size * index)[0] for index in range(count)]
    require(1 in kinds, f"{name} has no loadable segment")
    if static:
        require(kind == 2 and not {2, 3} & set(kinds), f"{name} is not a static program")


def unpack(data, name):
    decoder = zlib.decompressobj(16 + zlib.MAX_WBITS)
    found = decoder.decompress(data, IMAGE_LIMIT + 1)
    require(len(found) <= IMAGE_LIMIT, f"the {name} is too large")
    require(decoder.eof and not decoder.unused_data, f"the {name} is not one whole gzip stream")
    return found


def properties(blob, path, option="-p"):
    return subprocess.check_output(["fdtget", option, blob, path], text=True).split()


def check_dtb(data, installed):
    with tempfile.TemporaryDirectory() as directory:
        blob, wanted = os.path.join(directory, "fit.dtb"), os.path.join(directory, "wanted.dtb")
        Path(blob).write_bytes(data)
        stack, parents = ["/"], []
        while stack:
            node = stack.pop()
            for child in properties(blob, node, "-l"):
                path = node.rstrip("/") + "/" + child
                stack.append(path)
                if child == "partition@340000":
                    parents.append(node)
        require(len(parents) == 1, "the DTB does not have exactly one partition@340000")
        children = properties(blob, parents[0], "-l")
        require(len(children) == PARTITIONS, f"{len(children)} partitions instead of {PARTITIONS}")
        writable = [child for child in children
                    if "read-only" not in properties(blob, parents[0] + "/" + child)]
        require(writable == ["partition@340000"], f"writable partitions: {writable}")
        label = subprocess.check_output(
            ["fdtget", blob, parents[0] + "/partition@340000", "label"], text=True).strip()
        require(label == "ubi0", f"partition@340000 is {label}")
        subprocess.run([HERE / "make-flasher-dtb.sh", installed, wanted], check=True)
        require(Path(wanted).read_bytes() == data, "the DTB differs from the one derived from the build")


def check(fit_path, build, reboot_arg):
    fit = str(fit_path)
    read(fit_path, FIT_LIMIT)
    kernel = payload(fit, "kernel-1", "kernel", 0x40200000, os="linux", compression="gzip", entry=0x40200000)
    dtb = payload(fit, "fdt-1", "flat_dt", 0x46000000, compression="none")
    ramdisk = payload(fit, "ramdisk-1", "ramdisk", 0x52000000, os="linux", compression="none")
    value = subprocess.check_output(["fdtget", fit, "/configurations", "default"], text=True).strip()
    require(value == "conf-1", "the FIT has another default configuration")
    require(properties(fit, "/configurations", "-l") == ["conf-1"], "the FIT has other configurations")
    for name in ("kernel", "fdt", "ramdisk"):
        value = subprocess.check_output(["fdtget", fit, "/configurations/conf-1", name], text=True).strip()
        require(value == name + "-1", f"conf-1 uses {value}")

    image = unpack(kernel, "kernel")
    require(image == read(build / "images/cannoli-612-Image", IMAGE_LIMIT), "the kernel is not the one of the build")
    require(b"opendot_guard" not in image, "the kernel has the slot write guard")
    check_dtb(dtb, build / "images/mt8519-amazon-cannoli-ro.dtb")

    target = build / "target/usr/sbin"
    wanted = {f"usr/sbin/{name}": (target / name).read_bytes() for name in MTD_TOOLS}
    wanted["usr/sbin/sha256sum"] = (HERE / "sha256sum.sh").read_bytes()
    wanted["usr/sbin/opendot-flash"] = (HERE / "opendot-flash.sh").read_bytes()
    wanted["usr/sbin/reboot_arg"] = reboot_arg.read_bytes()
    archive = unpack(ramdisk, "initramfs")
    overlay = entries(archive)
    require(set(overlay) == set(wanted) | {"init", "usr", "usr/sbin"},
            f"the overlay has other files: {sorted(set(overlay) ^ (set(wanted) | {'init', 'usr', 'usr/sbin'}))}")
    for name, data in wanted.items():
        mode, found = overlay[name]
        require(mode == stat.S_IFREG | 0o755, f"{name} is not an executable file")
        require(found == data, f"{name} differs from the build")
        if not found.startswith(b"#!/bin/sh\n"):
            elf(name, found, name.endswith("reboot_arg"))
    init = overlay["init"][1]
    require(overlay["init"][0] == stat.S_IFREG | 0o755, "init is not executable")
    require(init.count(NO_DEADMAN) == 1 and b"sysrq" not in init and b"keepalive" not in init,
            "the FIT was not built with --deadman 0")

    base = base_archive(image)
    files = entries(base)
    for name in BASE_TOOLS:
        require(name in files, f"the kernel's initramfs has no {name}")
        elf(name, files[name][1], False)
    busybox = files["bin/busybox"][1]
    missing = [name for name in OFFERED["applets"] if b"\0" + name.encode() + b"\0" not in busybox]
    require(not missing, f"BusyBox lacks {missing}")
    offered = {name.rsplit("/", 1)[1] for name in (*files, *overlay) if name.rpartition("/")[0] in ("bin", "sbin", "usr/sbin")}
    missing = [name for name in OFFERED["commands"] if name not in offered]
    require(not missing, f"a shell does not find {missing}")
    report = {name: data for name, (mode, data) in overlay.items() if stat.S_ISREG(mode)}
    report.update({name: files[name][1] for name in BASE_TOOLS})
    return {"Image": image, "flasher.dtb": dtb, "overlay.cpio": archive, "base.cpio": base}, report


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--extract", type=Path)
    parser.add_argument("fit", type=Path)
    parser.add_argument("build", type=Path)
    parser.add_argument("reboot_arg", type=Path)
    args = parser.parse_args()
    try:
        parts, report = check(args.fit, args.build, args.reboot_arg)
    except (OSError, ValueError, struct.error, zlib.error, subprocess.CalledProcessError) as error:
        sys.exit(f"check_fit: REJECTED: {error}")
    if args.extract:
        args.extract.mkdir(parents=True, exist_ok=True)
        for name, data in parts.items():
            (args.extract / name).write_bytes(data)
    for name, data in sorted(report.items()):
        print(f"{hashlib.sha256(data).hexdigest()} {len(data):8} /{name}")
    data = args.fit.read_bytes()
    print(f"FIT {hashlib.sha256(data).hexdigest()} {len(data)} bytes, deadman 0, only ubi0 writable, no write guard")


if __name__ == "__main__":
    main()

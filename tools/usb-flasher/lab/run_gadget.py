#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
LAB = REPO / "bootctl-ubi/lab/kernel.config"
BASE = REPO / "buildroot/board/cannoli/echo64/configs/mt8519-612-base.config"
IDS = REPO / "tools/usb-ids.py"
entry = runpy.run_path(str(REPO / "tools/check-ram-audio-fit.py"))["entry"]
KERNEL_DEFAULT = ("0525", "a4a7", "")


def require(condition, reason):
    if not condition:
        sys.exit(f"lab: FAILED: {reason}")


def build(tree, out, cmdline, jobs):
    out.mkdir(parents=True, exist_ok=True)
    make = ["make", "-s", "-C", str(tree), f"O={out}", f"-j{jobs}"]
    environment = dict(os.environ, ARCH="arm64", CROSS_COMPILE="aarch64-linux-gnu-", KBUILD_BUILD_TIMESTAMP="@0",
                       KBUILD_BUILD_USER="lab", KBUILD_BUILD_HOST="lab", KBUILD_BUILD_VERSION="1")
    wanted = LAB.read_text() + (HERE / "gadget.config").read_text() + f'CONFIG_CMDLINE="{cmdline}"\n'
    subprocess.run([*make, "allnoconfig"], env=environment, check=True)
    with open(out / ".config", "a", encoding="utf-8") as file:
        file.write(wanted)
    subprocess.run([*make, "olddefconfig"], env=environment, check=True)
    config = (out / ".config").read_text().splitlines()
    missing = [line for line in wanted.splitlines() if line not in config]
    require(not missing, f"the kernel configuration has no {missing}")
    subprocess.run([*make, "Image"], env=environment, check=True)
    return out / "arch/arm64/boot/Image"


def initramfs(path, root):
    files = [("bin", 0o40755, b""), ("lib", 0o40755, b""), ("dev", 0o40755, b""), ("proc", 0o40755, b""), ("sys", 0o40755, b""), ("run", 0o40755, b""),
             ("bin/busybox", 0o100755, (root / "busybox").read_bytes()), ("bin/sh", 0o120777, b"busybox"),
             ("bin/mkdir", 0o120777, b"busybox"), ("bin/rm", 0o120777, b"busybox"),
             ("lib/ld-musl-aarch64.so.1", 0o100755, (root / "ld-musl-aarch64.so.1").read_bytes()),
             ("init", 0o100755, (HERE / "guest-gadget.sh").read_bytes()),
             ("od1.sh", 0o100755, (REPO / "web-flasher/shared/od1.sh").read_bytes())]
    path.write_bytes(b"".join(entry(at + 1, mode, name, data) for at, (name, mode, data) in enumerate(files)) + entry(0, 0, "TRAILER!!!"))


def run(image, initrd):
    result = subprocess.run(
        ["qemu-system-aarch64", "-M", "virt,gic-version=3", "-cpu", "cortex-a55", "-smp", "1", "-m", "256M", "-nodefaults", "-no-user-config",
         "-nic", "none", "-display", "none", "-monitor", "none", "-no-reboot", "-serial", "stdio", "-kernel", str(image), "-initrd", str(initrd),
         "-append", "g_serial.idVendor=0x0525 g_serial.idProduct=0xffff g_serial.iSerialNumber=LOADER"],
        stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=180)
    print(result.stdout)
    lines = [line.strip() for line in result.stdout.splitlines()]
    require("LAB PASSED" in lines, "the transfer in the guest")
    return {name: value for name, value in re.findall(r"^LAB (\w+) ?(.*?)\r?$", result.stdout, re.MULTILINE)}


def check(seen, cmdline, numbers):
    vendor, product, serial = numbers
    require(seen["cmdline"] == cmdline, "the guest ran with another command line")
    got = (seen["idVendor"], seen["idProduct"], seen["serial"])
    require(got == numbers, f"the device is {got} instead of {numbers}")
    raw = bytes.fromhex(seen["descriptor"])
    require(len(raw) == 18 and raw[:2] == b"\x12\x01", "no device descriptor")
    require(raw[8:12] == bytes.fromhex(vendor)[::-1] + bytes.fromhex(product)[::-1], f"device descriptor {raw.hex()}")
    require(bool(raw[16]) == bool(serial), f"serial number index {raw[16]}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("tree", type=Path, help="unpacked linux-6.12.120")
    parser.add_argument("root", type=Path, help="directory with an arm64 busybox and ld-musl-aarch64.so.1")
    parser.add_argument("work", type=Path)
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    require(shutil.which("qemu-system-aarch64"), "qemu-system-aarch64 is not installed")
    base = re.search(r'^CONFIG_CMDLINE="(.*)"$', BASE.read_text(), re.MULTILINE)[1]
    entries = subprocess.run([sys.executable, "-IB", str(IDS), "cmdline"], check=True, capture_output=True, text=True).stdout.strip()
    words = dict(word.split("=", 1) for word in entries.split())
    numbers = (words["g_serial.idVendor"][2:], words["g_serial.idProduct"][2:], words["g_serial.iSerialNumber"])
    initrd = args.work / "initrd"
    args.work.mkdir(parents=True, exist_ok=True)
    initramfs(initrd, args.root)
    for name, cmdline, expected in (("installer", f"{base} {entries}", numbers), ("installed", base, KERNEL_DEFAULT)):
        image = build(args.tree, args.work / name, cmdline, args.jobs)
        check(run(image, initrd), cmdline, expected)
        print(f"lab: {name}: {':'.join(expected[:2])} '{expected[2]}', od1 transfer passed", flush=True)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
from pathlib import Path
import re
import runpy
import shutil
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
BASE = REPO / "buildroot/board/cannoli/echo64/configs/mt8519-612-base.config"
lab = runpy.run_path(str(HERE / "run.py"))
binding = runpy.run_path(str(REPO / "tools/check-system-binding.py"))
OTHER = "console=ttyAMA0 g_serial.idVendor=0x0525 g_serial.idProduct=0xffff g_serial.iSerialNumber=LOADER rdinit=/bin/false"
STAGE1 = "opendot-stage1: watchdog supervisor did not start; resetting"


def require(condition, reason):
    if not condition:
        sys.exit(f"lab: FAILED: {reason}")


def boot(work, blob, image, name, initrd):
    memory = work / f"{name}.mem"
    memory.unlink(missing_ok=True)
    extra = []
    if initrd:
        path = work / f"{name}.cpio"
        path.write_bytes(initrd)
        extra = ["-initrd", str(path)]
    ended = lab["qemu"](memory, 512, ["-M", "virt,gic-version=3,virtualization=on,memory-backend=ram", "-dtb", blob, "-serial", "none",
                                      "-kernel", str(image), "-append", OTHER, *extra], work / f"{name}.qemu", 120)
    with open(memory, "rb") as file:
        file.seek(lab["CONSOLE"] - lab["RAM"])
        data = file.read(lab["CONSOLE_SIZE"])
    memory.unlink()
    magic, start, size = struct.unpack_from("<III", data)
    require(magic == 0x43474244 and size <= lab["CONSOLE_SIZE"] - 12, f"{name}: no console in RAM, see {name}.qemu")
    text = data[12:12 + size]
    text = (text[start:] + text[:start]).decode("utf-8", "replace").replace("\0", "")
    (work / f"{name}.txt").write_text(text)
    require(ended, f"{name}: still running after 120 s")
    for line in ("Kernel panic", "Oops", "Internal error"):
        require(line not in text, f"{name}: the kernel logged '{line}'")
    return text


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image", type=Path, help="cannoli-612-installer-Image")
    parser.add_argument("work", type=Path)
    args = parser.parse_args()
    require(shutil.which("qemu-system-aarch64"), "qemu-system-aarch64 is not installed")
    args.work.mkdir(parents=True, exist_ok=True)
    blob = lab["board"](args.work)
    zstd = binding["load_zstd"]()
    files = binding["entries"](binding["unpack"](zstd, binding["find_initramfs"](zstd, args.image.read_bytes())))
    require("etc/opendot/system.manifest" in files, "the kernel has another built-in initramfs")

    text = boot(args.work, blob, args.image, "installer-own-init", b"")
    require("Run /init as init process" in text and STAGE1 in text, "the built-in stage 1 did not run")
    print("lab: PASSED the kernel starts and runs the /init of its built-in initramfs, which stops at the missing watchdog")

    text = boot(args.work, blob, args.image, "installer-guest", lab["archive"]((HERE / "guest-installer.sh").read_bytes(), {}))
    print("\n".join(re.findall(r"LAB .*", text)))
    seen = dict(re.findall(r"LAB (\w+) ?(.*?)\r?$", text, re.MULTILINE))
    require("PASSED" in seen, "the guest did not finish")
    base = re.search(r'^CONFIG_CMDLINE="(.*)"$', BASE.read_text(), re.MULTILINE)[1]
    entries = subprocess.run([sys.executable, "-IB", str(REPO / "tools/usb-ids.py"), "cmdline"],
                             check=True, capture_output=True, text=True).stdout.strip()
    words = dict(word.split("=", 1) for word in entries.split())
    require(seen["cmdline"] == f"{base} {entries}", "another command line")
    for name in ("idVendor", "idProduct"):
        require(int(seen[name]) == int(words[f"g_serial.{name}"], 16), f"g_serial has another {name}")
    require(seen["iSerialNumber"] == words["g_serial.iSerialNumber"], "g_serial has another serial number")
    require(seen["guard"] == "absent" and "opendot guard:" not in text, "the kernel has the slot write guard")
    print("lab: PASSED the command line, the numbers of g_serial and no slot write guard in the running kernel")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
import hashlib
import os
from pathlib import Path
import re
import runpy
import shutil
import struct
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import test_transfer
import transfer

HERE = Path(__file__).resolve().parent
TOOL = HERE.parent / "transfer.py"
entry = runpy.run_path(str(HERE.parents[2] / "tools/check-ram-audio-fit.py"))["entry"]
MIB = 1 << 20
MEMORY, NAND_AT = 1088, 512
PAGE, OOB, PEB, PEBS, ALL_PEBS, HEAD = 4096, 256, 262144, 2027, 2048, 13
MAGIC, TORN_ECC = 0x53594E54, 0x7F
BAD, BROKEN = 100, 200
INVERT = bytes(255 - value for value in range(256))
INIT = b"""#!/bin/sh
export PATH=/usr/sbin:/sbin:/bin
mount -t devtmpfs devtmpfs /dev
busybox ln -s ttyAMA0 /dev/ttyGS0
busybox stty -F /dev/ttyAMA0 crtscts
exec /init
"""


def require(condition, reason):
    if not condition:
        sys.exit(f"lab: FAILED: {reason}")


def make_nand(memory):
    expected = {f"mtd{index}.bin": hashlib.sha256() for index in range(8)}
    with open(memory, "wb") as file:
        file.truncate(MEMORY * MIB)
        file.seek(NAND_AT * MIB)
        for peb in range(ALL_PEBS):
            data = os.urandom(PEB)
            file.write(data.translate(INVERT))
            if peb == HEAD + BAD:
                data = b"\xff" * PEB
            if peb < 7 or HEAD <= peb < HEAD + PEBS:
                raw = b"".join(data[at:at + PAGE] + b"\xff" * OOB for at in range(0, PEB, PAGE))
                expected[f"mtd{min(peb, 7)}.bin"].update(raw)
        file.write(struct.pack("<I", MAGIC))
        table = file.tell()
        file.seek(table + HEAD + BAD)
        file.write(b"\x01")
        file.seek(table + ALL_PEBS + (HEAD + BROKEN) * PEB // PAGE * 2)
        file.write(bytes([TORN_ECC]))
    return {name: digest.hexdigest() for name, digest in expected.items()}


class Flasher:
    def __init__(self, lab, work):
        self.lab, self.work = lab, work

    def __enter__(self):
        memory, initrd = self.work / "ram", self.work / "initrd"
        own = entry(1, 0o100755, "lab-init", INIT) + entry(0, 0, "TRAILER!!!")
        initrd.write_bytes(b"".join((self.lab / "parts" / name).read_bytes() for name in ("base.cpio", "overlay.cpio")) + own)
        self.log = open(self.work / "qemu.log", "w+", encoding="utf-8")
        self.process = subprocess.Popen(
            ["qemu-system-aarch64", "-M", "virt,gic-version=3,memory-backend=ram", "-cpu", "cortex-a55", "-smp", "1", "-m", f"{MEMORY}M",
             "-object", f"memory-backend-file,id=ram,size={MEMORY}M,mem-path={memory},share=on",
             "-nodefaults", "-no-user-config", "-nic", "none", "-display", "none", "-monitor", "none", "-no-reboot", "-serial", "pty",
             "-kernel", str(self.lab / "kernel/out/arch/arm64/boot/Image"), "-initrd", str(initrd), "-append",
             "loglevel=1 panic=1 mem=512M synthnand.phys=0x60000000 rdinit=/lab-init"],
            stdin=subprocess.DEVNULL, stdout=self.log, stderr=subprocess.STDOUT)
        for _ in range(100):
            self.log.seek(0)
            found = re.search(r"redirected to (/dev/\S+)", self.log.read())
            if found:
                self.port = found[1]
                return self
            time.sleep(0.1)
        self.__exit__()
        sys.exit("lab: FAILED: QEMU gave no serial port")

    def __exit__(self, *_):
        self.process.kill()
        self.process.wait()
        self.log.close()

    def tool(self, *arguments):
        began = time.monotonic()
        done = subprocess.run([sys.executable, "-B", TOOL, "--port", self.port, *map(str, arguments)],
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False)
        require(done.returncode == 0, f"{arguments[0]} ended with {done.returncode}:\n{done.stdout}")
        print(f"PASSED {arguments[0]}, {time.monotonic() - began:.0f} s", flush=True)
        return done.stdout


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("lab", type=Path)
    parser.add_argument("work", type=Path)
    lab, parent = (path.resolve() for path in vars(parser.parse_args()).values())
    with tempfile.TemporaryDirectory(dir=parent) as folder:
        work = Path(folder)
        expected = make_nand(work / "ram")
        stage = work / "stage"
        (stage / "ota").mkdir(parents=True)
        for name, size in (("cannoli-612.itb", 7 * MIB + 4321), ("api.key", 45), ("ota/device.seed", 32)):
            (stage / name).write_bytes(os.urandom(size))
        with Flasher(lab, work) as flasher:
            print(flasher.tool("check"), end="")
            echo = transfer.Echo(flasher.port)
            echo.connect()
            missing = set(test_transfer.USED_APPLETS) - set(echo.must("busybox --list").split())
            echo.close()
            require(not missing, f"the flasher has no {' '.join(sorted(missing))}")
            require("holds exactly these 3 files" in flasher.tool("put", stage), "the folder was not verified")
            flasher.tool("get", "stage", work / "back")
            subprocess.run(["diff", "-r", stage, work / "back"], check=True)
            text = flasher.tool("dump", work / "dump")
            print(text[text.index("VERIFIED"):], end="")
        sums = dict(reversed(line.split("  ")) for line in (work / "dump/SHA256SUMS").read_text().splitlines())
        require(sums == expected, "the dump is not the content of the NAND")
        for name, digest in expected.items():
            with open(work / "dump" / name, "rb") as file:
                found = hashlib.sha256()
                shutil.copyfileobj(file, type("Sink", (), {"write": staticmethod(found.update)}))
            require(found.hexdigest() == digest, f"{name} differs from the NAND")
        require(f"uncorrectable bit errors at 0x{BROKEN * PEB:x}" in text, "the page with uncorrectable errors was not reported")
    print("PASSED the dump holds every byte of the NAND")


if __name__ == "__main__":
    main()

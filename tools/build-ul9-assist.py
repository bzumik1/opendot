#!/usr/bin/env python3
import argparse
import ctypes
import hashlib
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile


IMAGE = "9fea62eded5f366f6bebe09b13c93e36a4840e6d8714597287616cecc5b21582"
AGENT = "bf904c06278674e3589ccf86afd83e6263017a337e980eda5e3133f9272788d9"
LOADER = "/lib/ld-musl-aarch64.so.1"
LIBS = ["libasound.so.2", "libc.so", "libgcc_s.so.1"]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def verify(path, dynamic):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1
            and info.st_uid == os.geteuid(), "unsafe executable")
    elf = subprocess.run(["readelf", "-W", "-h", "-l", "-d", path],
                         capture_output=True, text=True, check=True)
    require(not elf.stderr, "malformed ELF")
    header = elf.stdout
    for field, value in [("Class", "ELF64"), ("Data", "2's complement, little endian"),
                         ("Machine", "AArch64"), ("Type", "DYN" if dynamic else "EXEC")]:
        require(re.search(rf"^ +{field}: +{value}\b", header, re.M), "unexpected ELF header")
    loaders = re.findall(r"Requesting program interpreter: ([^\]]+)", header)
    libs = re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", header)
    require(loaders == ([LOADER] if dynamic else [])
            and sorted(libs) == (LIBS if dynamic else [])
            and not re.search(r"\((?:RUNPATH|RPATH)\)", header), "unexpected runtime")
    if not dynamic:
        require("INTERP" not in header and "DYNAMIC" not in header, "expected static ELF")
    data = path.read_bytes()
    require(all(token in data for token in (b"--action-once-fd3", b"--button-only",
                                            b"serve-ul9", b"tlv320adc5140")), "missing Assist mode")
    path.chmod(0o700)
    require(stat.S_IMODE(path.stat().st_mode) == 0o700, "unsafe mode")


def publish(pair, out):
    rename = ctypes.CDLL(None, use_errno=True).renameat2
    if rename(-100, os.fsencode(pair), -100, os.fsencode(out), 1):
        err = ctypes.get_errno()
        raise OSError(err, os.strerror(err))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image", type=Path)
    parser.add_argument("image_sha256")
    parser.add_argument("agent_sha256")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    require((args.image_sha256, args.agent_sha256) == (IMAGE, AGENT), "unreviewed pair")
    image, out = args.image, args.output
    require(image.is_absolute() and image.resolve(strict=True) == image and image.is_file(),
            "expected canonical regular image")
    require(out.is_absolute() and out.name not in ("", "..")
            and out.parent.resolve(strict=True) == out.parent
            and not os.path.lexists(out), "expected fresh canonical output")
    parent = out.parent.stat()
    require(parent.st_uid == os.geteuid() and not parent.st_mode & 0o022,
            "unsafe output parent")
    os.umask(0o077)
    os.environ["LC_ALL"] = "C"
    os.environ["SOURCE_DATE_EPOCH"] = "0"
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        os.environ["TMPDIR"] = tmp
        snapshot = Path(tmp) / "image.sqfs"
        shutil.copyfile(image, snapshot)
        require(digest(snapshot) == args.image_sha256, "image digest mismatch")
        pair = Path(tmp) / "pair"
        pair.mkdir(mode=0o700)
        agent = pair / "opendot-agent-ul9"
        with agent.open("xb") as stream:
            subprocess.run(["unsquashfs", "-processors", "1", "-cat", snapshot,
                            "usr/bin/opendot-agent-ul9"], stdout=stream, check=True)
        require(digest(agent) == args.agent_sha256, "agent digest mismatch")
        verify(agent, True)
        supervisor = pair / "ul9-assist"
        source = Path(__file__).resolve().with_name("ul9-assist.c")
        subprocess.run([os.environ.get("CROSS_CC", "aarch64-linux-gnu-gcc"),
                        "-std=gnu11", "-O2", "-Wall", "-Wextra", "-Werror",
                        "-static", "-s", "-o", supervisor, source], check=True)
        verify(supervisor, False)
        hashes = [(digest(p), p.name) for p in (supervisor, agent)]
        publish(pair, out)
    for checksum, name in hashes:
        print(checksum, name, sep="  ")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error))

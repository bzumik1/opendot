import argparse
import hashlib
import os
from pathlib import Path
import runpy
import stat
import subprocess
import sys
import tempfile
import zlib

TOOLS = Path(__file__).resolve().parent
LIMIT = 0x1000000 - 0x2000
KERNEL = 0x40200000
MAX_IMAGE = 0x42FC0000 - KERNEL


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def read(path, limit):
    with path.open("rb") as source:
        data = source.read(limit + 1)
    require(0 < len(data) <= limit, f"invalid length for {path}")
    return data


def run(*args):
    return subprocess.check_output(args, env={**os.environ, "LC_ALL": "C"})


def check_node(fit, path, children, properties):
    for option, expected in (("-l", children), ("-p", properties)):
        names = run("fdtget", option, fit, path).decode("ascii").splitlines()
        kind = "children" if option == "-l" else "properties"
        require(sorted(names) == sorted(expected),
                f"{path} expected {kind} {sorted(expected)}, found {sorted(names)}")
    result = {}
    for name, expected in properties.items():
        raw = run("fdtget", "-t", "r", fit, path, name)
        require(raw.endswith(b"\n"), f"cannot read {path} {name}")
        value = raw[:-1]
        if isinstance(expected, str):
            expected = expected.encode() + b"\0"
        elif isinstance(expected, int):
            expected = expected.to_bytes(4, "big")
        require(expected is None or value == expected, f"wrong {path} {name}")
        result[name] = value
    return result


def payload(fit, name, kind, load, **extra):
    path = "/images/" + name
    fields = check_node(fit, path, ["hash-1"], {
        "description": None, "data": None, "type": kind, "arch": "arm64", "load": load, **extra,
    })
    data = fields["data"]
    check_node(fit, path + "/hash-1", [], {"algo": "sha256", "value": hashlib.sha256(data).digest()})
    return data


def match_gzip(data, expected, name):
    decoder = zlib.decompressobj(16 + zlib.MAX_WBITS)
    actual = decoder.decompress(data, len(expected) + 1)
    require(decoder.eof and not decoder.unused_data and actual == expected,
            f"{name} differs from the reviewed inputs or contains extra data")


def entry(ino, mode, name, data=b""):
    path = name.encode() + b"\0"
    fields = (ino, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(path), 0)
    header = b"070701" + b"".join(b"%08X" % field for field in fields) + path
    return header + bytes(-len(header) % 4) + data + bytes(-len(data) % 4)


def overlay(init, helper):
    return b"".join([
        entry(1, 0o100755, "init", init),
        entry(2, 0o40755, "usr"),
        entry(3, 0o40755, "usr/sbin"),
        entry(4, 0o100755, "usr/sbin/od-alsactl-ro", helper),
        entry(0, 0, "TRAILER!!!"),
    ])


def check_helper(path, data):
    require(data[:7] == b"\x7fELF\x02\x01\x01" and data[18:20] == b"\xb7\x00"
            and data[16:18] in (b"\x02\x00", b"\x03\x00"), "expected an AArch64 executable")
    headers = run("readelf", "-lW", path)
    require(b"LOAD" in headers and b"INTERP" not in headers and b"NEEDED" not in run("readelf", "-dW", path),
            "expected a static helper")
    require(b"usage: od-alsactl-ro get NAME" in data and b"/dev/snd/controlC0" in data
            and b"OD_ALSA_CTL" not in data, "expected the read-only helper")


def check_board(dtb):
    board = TOOLS.parent / "buildroot/board/cannoli"
    run("sh", board / "check-chosen.sh", dtb)
    run("sh", board / "check-sound-dtb.sh", "dtc", dtb, "--playback-disabled")
    require(run("fdtget", "-t", "r", dtb, "/", "compatible") == b"amazon,cannoli\0mediatek,mt8519\0\n",
            "expected the Cannoli board")
    base = "/soc/spi@11018000/flash@0/partitions"
    labels = ["brhgptlk_0", "reserve_0", "brhgptlk_1", "reserve_1",
              "brhgptlk_2", "reserve_2", "brhgptlk_3", "ubi0"]
    offsets = [0, 0x40000, 0x100000, 0x140000, 0x200000, 0x240000, 0x300000, 0x340000]
    nodes = [f"partition@{offset:x}" for offset in offsets]
    check_node(dtb, base, nodes, {"compatible": "fixed-partitions", "#address-cells": 1, "#size-cells": 1})
    require(run("fdtget", "-l", dtb, base).decode().splitlines() == nodes, "unexpected MTD order")
    for node, label, start, end in zip(nodes, labels, offsets, offsets[1:] + [0x1FE00000], strict=True):
        reg = start.to_bytes(4, "big") + (end - start).to_bytes(4, "big")
        check_node(dtb, f"{base}/{node}", [], {"label": label, "reg": reg, "read-only": b""})
    check_node(dtb, "/soc/watchdog@10007000", ["bootstate", "reboot-mode", "reboot-mode-opendot"], {
        "compatible": b"mediatek,mt8519-wdt\0mediatek,mt6589-wdt\0syscon\0simple-mfd\0",
        "reg": None, "interrupts": None, "#reset-cells": 1,
    })
    for node in ("bootstate", "reboot-mode-opendot"):
        status = run("fdtget", "-t", "r", dtb, "/soc/watchdog@10007000/" + node, "status")
        require(status == b"disabled\0\n", f"{node} must be disabled")


def check_stage1(image):
    binding = runpy.run_path(str(TOOLS / "check-system-binding.py"))
    try:
        lib = binding["load_zstd"]()
        files = binding["entries"](binding["unpack"](lib, binding["find_initramfs"](lib, image)))
    except binding["Refused"] as error:
        raise ValueError(str(error)) from error
    for name in ("bin", "usr", "usr/sbin", "lib", "dev", "sys", "proc"):
        require(name in files and stat.S_ISDIR(files[name][0]), f"missing stage 1 directory {name}")
    require("usr/sbin/od-alsactl-ro" not in files, "stage 1 already contains the diagnostic helper")
    for name in ("init", "bin/busybox", "lib/ld-musl-aarch64.so.1"):
        require(name in files and files[name][:2] == (0o100755, 1), f"unexpected stage 1 {name}")
    for applet in ("sh", "mount", "grep", "cat", "rm", "sleep"):
        link = files.get("bin/" + applet)
        require(link and stat.S_ISLNK(link[0]) and link[2] == b"busybox\0", f"missing BusyBox link {applet}")
    busybox = files["bin/busybox"][2]
    for applet in ("sh", "mount", "grep", "cat", "rm", "sleep", "dd", "od", "tr", "dmesg"):
        require(b"\0" + applet.encode() + b"\0" in busybox, f"missing BusyBox name {applet}")
    return files


def export_mixer(directory, files, init, helper, sound):
    directory.mkdir(mode=0o700)
    for name, data in (("bin/busybox", files["bin/busybox"][2]),
                       ("lib/ld-musl-aarch64.so.1", files["lib/ld-musl-aarch64.so.1"][2]),
                       ("init", init), ("usr/sbin/od-alsactl-ro", helper)):
        path = directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as output:
            output.write(data)
        path.chmod(0o755)
    for prop, data in sound.items():
        with (directory / prop).open("xb") as output:
            output.write(data)


def verify(directory, blob, image, dtb, helper, init):
    fit = directory / "audio.itb"
    fit.write_bytes(blob)
    dtb_path = directory / "board.dtb"
    dtb_path.write_bytes(dtb)
    helper_path = directory / "helper"
    helper_path.write_bytes(helper)
    require(blob[:4] == b"\xd0\x0d\xfe\xed" and int.from_bytes(blob[4:8], "big") == len(blob),
            "invalid FIT size or header")
    root = check_node(fit, "/", ["images", "configurations"],
                      {"timestamp": None, "description": None, "#address-cells": 1})
    require(len(root["timestamp"]) == 4, "invalid timestamp")
    check_node(fit, "/configurations", ["conf-1"], {"default": "conf-1"})
    check_node(fit, "/configurations/conf-1", [], {
        "description": None, "kernel": "kernel-1", "fdt": "fdt-1", "ramdisk": "ramdisk-1",
    })
    check_node(fit, "/images", ["kernel-1", "fdt-1", "ramdisk-1"], {})
    require(image[56:60] == b"ARMd" and image[8:16] == bytes(8) and image[24] & 8
            and 0 < int.from_bytes(image[16:24], "little") <= MAX_IMAGE, "invalid ARM64 Image layout")
    match_gzip(payload(fit, "kernel-1", "kernel", KERNEL, compression="gzip", os="linux", entry=KERNEL),
               image, "kernel")
    require(b"OpenDot Safe Mode and ramp switches are read-only\n\0" in image,
            "missing read-only speaker switches")
    require(b"OpenDot limits verified on %s, speaker playback %s\n\0" in image,
            "missing amplifier limits")
    require(payload(fit, "fdt-1", "flat_dt", 0x46000000, compression="none") == dtb, "DTB mismatch")
    check_board(dtb_path)
    check_helper(helper_path, helper)
    match_gzip(payload(fit, "ramdisk-1", "ramdisk", 0x52000000, compression="none", os="linux"),
               overlay(init, helper), "diagnostic overlay")
    return check_stage1(image)


def check(fit, image_path, dtb_path, helper_path, mixer_dir):
    blob = read(fit, LIMIT)
    image = read(image_path, MAX_IMAGE)
    dtb = read(dtb_path, LIMIT)
    helper = read(helper_path, LIMIT)
    init = (TOOLS / "ram-audio-init.sh").read_bytes()
    with tempfile.TemporaryDirectory() as directory:
        files = verify(Path(directory), blob, image, dtb, helper, init)
        sound = {}
        if mixer_dir is not None:
            for prop, length in (("opendot,control-max", 20), ("opendot,amp-registers", 36)):
                raw = run("fdtget", "-t", "r", Path(directory) / "board.dtb", "/sound", prop)
                require(len(raw) == length + 1 and raw.endswith(b"\n"), f"unexpected /sound {prop}")
                sound[prop] = raw[:-1]
    require(read(fit, LIMIT) == blob, "FIT changed during verification")
    if mixer_dir is not None:
        export_mixer(mixer_dir, files, init, helper, sound)
    for label, data in (("Image", image), ("DTB", dtb), ("helper", helper),
                        ("init", init), ("FIT", blob)):
        print(f"{label} sha256 {hashlib.sha256(data).hexdigest()}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Check the offline Cannoli Session A FIT against reviewed inputs")
    parser.add_argument("--mixer-dir", type=Path, help="write the ARM64 mixer test inputs and sound properties to a new directory")
    for arg in ("fit", "image", "dtb", "helper"):
        parser.add_argument(arg, type=Path)
    args = parser.parse_args()
    try:
        check(args.fit.resolve(), args.image.resolve(), args.dtb.resolve(), args.helper.resolve(), args.mixer_dir)
    except (OSError, ValueError, zlib.error, subprocess.CalledProcessError) as error:
        sys.exit(f"RAM audio FIT refused: {error}")

import argparse
import hashlib
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import lab

IMAGES = "images"
SUMMED = (
    "cannoli-612-Image",
    "mt8519-amazon-cannoli-ro.dtb",
    "mt8519-amazon-cannoli-ram.dtb",
    "system-cannoli-base.sqfs",
    "system-cannoli-base.manifest",
)
KERNEL_IMAGE = "cannoli-612-Image"
SQFS = "system-cannoli-base.sqfs"
MANIFEST = "system-cannoli-base.manifest"
INITRAMFS = "initramfs_inc_data"
EMBEDDED_MANIFEST = "etc/opendot/system.manifest"
POLICY = "uboot"
BLOCK_BYTES = 4096
ARM64_MAGIC = b"ARMd"
ARM64_MAGIC_OFFSET = 56
LAB_BANNER = b"Linux version 6.12.120-stage1lab"


class Refused(Exception):
    pass


def read(path):
    with open(path, "rb") as handle:
        return handle.read()


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def parse_sums(text):
    sums = {}
    for line in text.splitlines():
        digest, separator, name = line.partition("  ")
        if not separator or len(digest) != 64 or name in sums:
            raise Refused(f"SHA256SUMS has an unusable line: {line!r}")
        sums[name] = digest
    if sorted(sums) != sorted(SUMMED):
        raise Refused(f"SHA256SUMS lists {sorted(sums)}, expected {sorted(SUMMED)}")
    return sums


def expected_manifest(sqfs):
    if sqfs[:4] != b"hsqs":
        raise Refused("the system is not SquashFS")
    if len(sqfs) % BLOCK_BYTES:
        raise Refused(f"the system is {len(sqfs)} bytes, not a multiple of {BLOCK_BYTES}")
    used = int.from_bytes(sqfs[40:48], "little")
    if not len(sqfs) - BLOCK_BYTES < used <= len(sqfs):
        raise Refused(f"the SquashFS superblock says {used} bytes but the file has {len(sqfs)}")
    return f"format 1\nslot-policy {POLICY}\nbytes {len(sqfs)}\nsha256 {sha256(sqfs)}\n".encode()


def run(command, data):
    result = subprocess.run(command, input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if result.returncode:
        raise Refused(f"{' '.join(command)} failed: {result.stderr.decode(errors='replace').strip()}")
    return result.stdout


def embedded_manifest(initramfs):
    cpio = run(["zstd", "-q", "-dc"], initramfs)
    names = run(["cpio", "-it", "--quiet"], cpio).decode().split("\n")
    for wanted in (EMBEDDED_MANIFEST, "init"):
        if names.count(wanted) != 1:
            raise Refused(f"the initramfs has {names.count(wanted)} entries named {wanted}, not 1")
    return run(["cpio", "-i", "--quiet", "--to-stdout", EMBEDDED_MANIFEST], cpio)


def check_snapshot(label, root):
    images = os.path.join(root, IMAGES)
    sums = parse_sums(read(os.path.join(images, "SHA256SUMS")).decode())
    files = {name: read(os.path.join(images, name)) for name in SUMMED}
    for name, digest in sums.items():
        if sha256(files[name]) != digest:
            raise Refused(f"{label}: {name} does not match SHA256SUMS")
    expected = expected_manifest(files[SQFS])
    if files[MANIFEST] != expected:
        raise Refused(f"{label}: {MANIFEST} does not describe {SQFS}")
    initramfs = read(os.path.join(root, INITRAMFS))
    kernel = files[KERNEL_IMAGE]
    if kernel.count(initramfs) != 1:
        raise Refused(f"{label}: {INITRAMFS} occurs {kernel.count(initramfs)} times in {KERNEL_IMAGE}, not 1")
    if embedded_manifest(initramfs) != expected:
        raise Refused(f"{label}: the initramfs manifest does not describe {SQFS}")
    fields = dict(line.split(" ", 1) for line in expected.decode().splitlines())
    return {
        "label": label,
        "sqfs_bytes": int(fields["bytes"]),
        "sqfs_sha256": fields["sha256"],
        "initramfs_sha256": sha256(initramfs),
        "initramfs_bytes": len(initramfs),
        "production_image_sha256": sums[KERNEL_IMAGE],
        "sums": sums,
    }


def check_lab_image(image):
    if image[ARM64_MAGIC_OFFSET:ARM64_MAGIC_OFFSET + 4] != ARM64_MAGIC:
        raise Refused("the lab kernel is not an arm64 Image")
    if LAB_BANNER not in image:
        raise Refused("the lab kernel is not a 6.12.120-stage1lab build")
    return {"sha256": sha256(image), "bytes": len(image), "guard_string": lab.GUARD_MARK in image}


def check_lab_kernels(guarded_path, unguarded_path):
    guarded, unguarded = read(guarded_path), read(unguarded_path)
    if guarded == unguarded:
        raise Refused("the guarded and the unguarded lab kernel are the same file content")
    kernels = {"guarded": check_lab_image(guarded), "unguarded": check_lab_image(unguarded)}
    if not kernels["guarded"]["guard_string"]:
        raise Refused(f"the guarded lab kernel does not contain {lab.GUARD_MARK.decode()}")
    if kernels["unguarded"]["guard_string"]:
        raise Refused(f"the unguarded lab kernel contains {lab.GUARD_MARK.decode()}")
    return kernels


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--snapshot", action="append", required=True, metavar="LABEL=DIR")
    parser.add_argument("--kernel-image", required=True)
    parser.add_argument("--kernel-image-unguarded", required=True)
    parser.add_argument("--harness", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    try:
        scenarios = lab.load_scenarios(os.path.join(args.harness, "scenarios.tsv"))
        print(f"PASS scenario table: the {len(scenarios)} row table bytes match the pinned sha256")
        snapshots = {}
        for item in args.snapshot:
            label, _, root = item.partition("=")
            snapshots[label] = check_snapshot(label, root)
            print(f"PASS snapshot {label}: SHA256SUMS, manifest, initramfs bound to {KERNEL_IMAGE}")
        if len({info["sqfs_sha256"] for info in snapshots.values()}) != len(snapshots):
            raise Refused("the snapshots carry the same system, the wrong-system scenarios would prove nothing")
        kernels = check_lab_kernels(args.kernel_image, args.kernel_image_unguarded)
        for variant, kernel in kernels.items():
            print(f"PASS lab kernel {variant}: arm64 Image, 6.12.120-stage1lab banner, "
                  f"{'with' if kernel['guard_string'] else 'without'} {lab.GUARD_MARK.decode()}, sha256 {kernel['sha256']}")
        print("PASS lab kernels: the guarded and the unguarded Image differ")
    except (Refused, OSError, ValueError) as error:
        print(f"FAIL {error}", file=sys.stderr)
        return 1
    os.makedirs(args.out, exist_ok=True)
    for label, info in snapshots.items():
        with open(os.path.join(args.out, f"{label}.json"), "w") as handle:
            json.dump(info, handle, indent=2, sort_keys=True)
            handle.write("\n")
    with open(os.path.join(args.out, "provenance.json"), "w") as handle:
        json.dump({"lab_kernels": kernels, "harness": lab.harness_hashes(args.harness)}, handle, indent=2, sort_keys=True)
        handle.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())

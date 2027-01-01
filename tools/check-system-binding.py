#!/usr/bin/env python3
import ctypes
import hashlib
import re
import stat
import sys

ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"
MAX_CPIO_BYTES = 64 * 1024 * 1024
BLOCK_BYTES = 4096
MANIFEST = "etc/opendot/system.manifest"
POLICY = "uboot"
GUARD = b"\0opendot_guard\0"
INSTALLER = re.compile(rb"g_serial\.(idVendor|idProduct|iSerialNumber)=")


class Refused(Exception):
    pass


def load_zstd():
    try:
        lib = ctypes.CDLL("libzstd.so.1")
    except OSError as error:
        raise Refused(f"no libzstd.so.1: {error}")
    lib.ZSTD_findFrameCompressedSize.restype = ctypes.c_size_t
    lib.ZSTD_findFrameCompressedSize.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
    lib.ZSTD_decompress.restype = ctypes.c_size_t
    lib.ZSTD_decompress.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t]
    lib.ZSTD_isError.restype = ctypes.c_uint
    lib.ZSTD_isError.argtypes = [ctypes.c_size_t]
    return lib


def find_initramfs(zstd, image):
    found = []
    at = image.find(ZSTD_MAGIC)
    while at >= 0:
        rest = image[at:]
        length = zstd.ZSTD_findFrameCompressedSize(rest, len(rest))
        if not zstd.ZSTD_isError(length):
            size_at = (at + length + 7) & ~7
            if image[size_at:size_at + 8] == length.to_bytes(8, "little"):
                found.append(rest[:length])
        at = image.find(ZSTD_MAGIC, at + 1)
    if len(found) != 1:
        raise Refused(f"the kernel holds {len(found)} built-in zstd initramfs, not 1")
    return found[0]


def unpack(zstd, frame):
    buffer = ctypes.create_string_buffer(MAX_CPIO_BYTES)
    length = zstd.ZSTD_decompress(buffer, MAX_CPIO_BYTES, frame, len(frame))
    if zstd.ZSTD_isError(length):
        raise Refused("the initramfs does not unpack")
    return buffer.raw[:length]


def entries(cpio):
    result = {}
    at = 0
    while True:
        header = cpio[at:at + 110]
        if len(header) != 110 or header[:6] != b"070701":
            raise Refused("the initramfs is not one newc cpio archive")
        try:
            fields = [int(header[6 + 8 * i:14 + 8 * i], 16) for i in range(13)]
        except ValueError:
            raise Refused("the initramfs has a damaged cpio header")
        mode, links, size, name_size = fields[1], fields[4], fields[6], fields[11]
        name_end = at + 110 + name_size
        raw = cpio[at + 110:name_end]
        data_at = (name_end + 3) & ~3
        if len(raw) != name_size or raw[-1:] != b"\0" or b"\0" in raw[:-1] or data_at + size > len(cpio):
            raise Refused("the initramfs has a damaged cpio entry")
        name = raw[:-1].decode("latin-1")
        if name == "TRAILER!!!":
            if cpio[data_at:].strip(b"\0"):
                raise Refused("the initramfs goes on after its cpio trailer")
            return result
        if any(part in ("", ".", "..") for part in name.split("/")):
            raise Refused(f"the initramfs has the unusual path '{name}'")
        if name in result:
            raise Refused(f"the initramfs has '{name}' twice")
        result[name] = (mode, links, cpio[data_at:data_at + size])
        at = (data_at + size + 3) & ~3


def embedded_manifest(image):
    zstd = load_zstd()
    files = entries(unpack(zstd, find_initramfs(zstd, image)))
    if MANIFEST not in files:
        raise Refused("the kernel has no system manifest")
    for parent in ("etc", "etc/opendot"):
        if parent not in files or not stat.S_ISDIR(files[parent][0]):
            raise Refused(f"/{parent} in the initramfs is not a directory")
    for name in ("init", MANIFEST):
        if name not in files or not stat.S_ISREG(files[name][0]) or files[name][1] != 1:
            raise Refused(f"/{name} in the initramfs is not a regular file of its own")
    return files[MANIFEST][2]


def expected_manifest(system):
    if system[:4] != b"hsqs":
        raise Refused("the system is not SquashFS")
    if len(system) % BLOCK_BYTES:
        raise Refused(f"the system is {len(system)} B, not a multiple of {BLOCK_BYTES}")
    used = int.from_bytes(system[40:48], "little")
    if not len(system) - BLOCK_BYTES < used <= len(system):
        raise Refused(f"the system is {len(system)} B, but its superblock says {used}")
    digest = hashlib.sha256(system).hexdigest()
    return f"format 1\nslot-policy {POLICY}\nbytes {len(system)}\nsha256 {digest}\n"


def check_slot_kernel(image):
    if INSTALLER.search(image):
        raise Refused("the kernel is the installer's: its command line sets the USB numbers of g_serial")
    if GUARD not in image:
        raise Refused("the kernel has no slot write guard, it is not one for a slot")


def check(image, system):
    check_slot_kernel(image)
    expected = expected_manifest(system)
    embedded = embedded_manifest(image)
    if embedded == b"unbound\n":
        raise Refused("the kernel is not bound to a system: its manifest says 'unbound'")
    lines = embedded.split(b"\n")
    if b"slot-policy stock-loader" in lines:
        raise Refused("the kernel is a development build: slot-policy stock-loader")
    if embedded == expected.encode():
        return expected
    if len(embedded) > 256 or len(lines) != 5 or lines[:2] != expected.encode().split(b"\n")[:2]:
        raise Refused(f"the system manifest of the kernel is not format 1 with slot-policy {POLICY}")
    raise Refused(f"the kernel is bound to another system: {lines[2]!r} {lines[3]!r}, given {expected.splitlines()[2:]}")


def main():
    if len(sys.argv) != 3:
        print(f"usage: {sys.argv[0]} IMAGE SYSTEM.sqfs", file=sys.stderr)
        return 2
    try:
        with open(sys.argv[1], "rb") as image, open(sys.argv[2], "rb") as system:
            manifest = check(image.read(), system.read())
    except (Refused, OSError) as error:
        print(f"check-system-binding: {error}", file=sys.stderr)
        return 1
    print("system binding: " + ", ".join(manifest.splitlines()[1:]))
    return 0


if __name__ == "__main__":
    sys.exit(main())

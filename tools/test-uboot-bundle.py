import os
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

SIZE = 4 * 258048
PREFIX = "376f67abac5b3027"
passed = 0


def run(*command, **options):
    return subprocess.run([str(c) for c in command], capture_output=True, text=True, **options)


def check(name, good, detail=""):
    global passed
    if not good:
        sys.exit(f"FAIL {name}\n{detail}")
    passed += 1
    print(f"ok   {name}")


def refused(name, done, text):
    check(name, done.returncode != 0 and text in done.stderr, f"{done.returncode}\n{done.stderr}")


def tree(key):
    names = b"key-name-hint\0rsa,modulus\0"
    body = struct.pack(">II", 1, 0)
    body += struct.pack(">I", 1) + b"signature\0\0\0"
    body += struct.pack(">I", 1) + b"key-test\0\0\0\0"
    body += struct.pack(">III", 3, len(key), 14) + key + bytes(-len(key) % 4)
    body += struct.pack(">IIII", 2, 2, 2, 9)
    head = 56
    total = head + len(body) + len(names)
    return struct.pack(">10I", 0xD00DFEED, total, head, head + len(body), 40, 17, 16, 0, len(names), len(body)) + bytes(16) + body + names


def loader(fill, key=b"k" * 256):
    code = bytearray(bytes([fill]) * 600000)
    struct.pack_into("<I", code, 0, 0x14000000 | 32)
    code[4:64] = bytes(60)
    code[56:60] = b"ARM\x64"
    struct.pack_into("<Q", code, 64, 0x44E00000)
    code[4096:4160] = b"OpenDot U-Boot 1" + bytes(48)
    return bytes(code) + tree(key)


def with_os(image, name):
    head = list(struct.unpack(">10I", image[:40]))
    total, struct_at, strings_at, reserve_at = head[1:5]
    body, strings = image[struct_at:struct_at + head[9]], image[strings_at:strings_at + head[8]]
    old = struct.pack(">III", 3, 6, strings.index(b"\0os\0") + 1) + b"linux\0\0\0"
    new = old[:4] + struct.pack(">I", len(name)) + old[8:12] + name + bytes(-len(name) % 4)
    assert body.count(old) == 1
    body = body.replace(old, new)
    grown = len(new) - len(old)
    assert struct_at < strings_at and total + grown <= SIZE
    head[1], head[3], head[9] = total + grown, strings_at + grown, len(body)
    changed = struct.pack(">10I", *head) + image[40:struct_at] + body + strings
    return changed + bytes(SIZE - len(changed))


OLDER = """#!/bin/sh
case ${{1:-}}:$# in
message:4 | seal:6)
	command=$1
	shift
	exec '{tool}' "$command" --existing "$@"
	;;
verify:3) exec '{tool}' "$@" ;;
esac
echo "usage: message UBOOT_B_FIT BL2_LIST NEW_MESSAGE" >&2
exit 1
"""


def main():
    tool = Path(sys.argv[1]).resolve()
    script = Path(__file__).resolve().parent / "make-uboot-bundle.sh"
    with tempfile.TemporaryDirectory() as name:
        dir = Path(name)
        os.umask(0o077)
        (dir / "u-boot-signed.bin").write_bytes(loader(1))
        packed = run(tool, "pack", dir / "u-boot-signed.bin", "2026.10", 3, 1700000000, dir / "pair")
        check("a stamped pair is packed", packed.returncode == 0, packed.stderr)
        a, b = dir / "pair/uboot_a.fit", dir / "pair/uboot_b.fit"
        check("both images fill the volume", a.stat().st_size == SIZE and b.stat().st_size == SIZE)
        facts = [dict(line.split(" ", 1) for line in run(tool, "describe", f).stdout.splitlines()) for f in (a, b)]
        check("the slot variants have different ids", facts[0]["build"] != facts[1]["build"] and [f["slot"] for f in facts] == ["a", "b"])
        refused("an existing directory is kept", run(tool, "pack", dir / "u-boot-signed.bin", "2026.10", 3, 1, dir / "pair"), "exists")
        refused("a stamped image is not stamped again", run(tool, "pack", b, "2026.10", 4, 1, dir / "x"), "")
        (dir / "none").write_bytes(bytes(600000))
        refused("a build without a stamp is refused", run(tool, "pack", dir / "none", "2026.10", 4, 1, dir / "x"), "")
        refused("a raw binary is no image", run(tool, "describe", dir / "u-boot-signed.bin"), "")

        key = dir / "approver.pem"
        run("openssl", "genpkey", "-algorithm", "ed25519", "-out", key)
        key.chmod(0o600)
        der = subprocess.run(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"], capture_output=True).stdout
        public = der[-32:].hex()
        listed = dir / "bl2"
        listed.write_text(f"bl2 262144 {PREFIX}{'1' * 48}\n")
        bundle = dir / "new.bundle"
        done = run("sh", script, tool, b, listed, key, public, bundle)
        check("a bundle is signed and verifies", done.returncode == 0 and "version 2026.10-3\n" in done.stdout, done.stderr)
        check("the bundle holds the b image", bundle.read_bytes().endswith(b.read_bytes()))
        refused("an existing bundle is kept", run("sh", script, tool, b, listed, key, public, bundle), "exists")
        refused("the a variant is not bundled", run("sh", script, tool, a, listed, key, public, dir / "x"), "b variant")
        refused("another approver is refused", run("sh", script, tool, b, listed, key, "0" * 64, dir / "x"), "not the expected")
        refused("another key does not verify", run(tool, "verify", "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a", bundle), "signature")
        for text, why in [("", "no BL2"), (f"bl2 262144 {'0' * 64}\n", "not a supported"), (f"bl2 262144 {PREFIX}\n", "not a BL2 build")]:
            listed.write_text(text)
            refused(f"a BL2 list is refused: {text.strip() or 'empty'}", run("sh", script, tool, b, listed, key, public, dir / "x"), why)
        listed.write_text(f"bl2 262144 {PREFIX}{'1' * 48}\n")
        key.chmod(0o644)
        refused("an open key file is refused", run("sh", script, tool, b, listed, key, public, dir / "x"), "open to others")
        key.chmod(0o600)
        old = dir / "old.fit"
        old.write_bytes(with_os(b.read_bytes(), b"u-boot\0"))
        found = run(tool, "describe", old)
        check("an image that names u-boot is still read", found.returncode == 0 and f"build {facts[1]['build']}\n" in found.stdout, found.stderr)
        refused("a new release that names u-boot is refused", run("sh", script, tool, old, listed, key, public, dir / "x"), "not linux")
        refused("the seal alone refuses it too", run(tool, "seal", old, listed, bundle, public, dir / "x"), "not linux")
        again = dir / "again.bundle"
        done = run("sh", script, "--existing", tool, old, listed, key, public, again)
        check("an existing release that names u-boot is signed again", done.returncode == 0 and "version 2026.10-3\n" in done.stdout, done.stderr)
        check("its bundle holds the same image", again.read_bytes().endswith(old.read_bytes()))
        older = dir / "older-tool"
        older.write_text(OLDER.format(tool=tool))
        older.chmod(0o755)
        refused("an older tool signs no new release", run("sh", script, older, old, listed, key, public, dir / "x"), "older than this script")
        refused("not even one that names linux", run("sh", script, older, b, listed, key, public, dir / "x"), "older than this script")
        older.write_text(OLDER.format(tool=tool).replace("usage: message", "usage: message --new"))
        refused("the rule does not rest on the usage text", run("sh", script, older, old, listed, key, public, dir / "x"), "usage")
        older.write_text(OLDER.format(tool=tool))
        same = dir / "same.bundle"
        done = run("sh", script, "--existing", older, old, listed, key, public, same)
        check("the tool of its own commit signs an existing release again", done.returncode == 0 and same.read_bytes() == again.read_bytes(), done.stderr)
        refused("another option is refused", run("sh", script, "--old", tool, old, listed, key, public, dir / "x"), "usage")
        damaged = bytearray(bundle.read_bytes())
        damaged[-SIZE + 5000] ^= 1
        (dir / "damaged").write_bytes(damaged)
        refused("a damaged bundle is refused", run(tool, "verify", public, dir / "damaged"), "")
        copy = dir / "copy"
        copy.write_bytes(os.urandom(0x40000))
        refused("an unknown BL2 is not measured", run(tool, "bl2", copy, copy, copy, copy), "not the supported BL2")
        check("nothing was left behind", not (dir / "x").exists())
    print(f"PASS: {passed} checks")


main()

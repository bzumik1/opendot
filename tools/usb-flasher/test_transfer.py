#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import contextlib
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import pty
import random
import re
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import termios
import threading
import time
import tty
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import transfer

APPLETS = "cat mkdir mv rm".split()
MIB = 1 << 20
PAGE, OOB, PEB = 4096, 256, 262144
BLOCKS = {0: 1, 1: 2, 2: 1, 3: 1, 4: 1, 5: 1, 6: 1, 7: 37}
USED_APPLETS = "awk base64 cat cut dd find grep head kill ln mkdir mv rm sed setsid sha256sum sort stty sync tail tr usleep wc".split()
BUSYBOX = """#!/bin/sh
case $1 in
%s) exec "%s" "$@" ;;
esac
echo "$1: applet not found" >&2
exit 127
"""
SHELL = """busybox() { "$OD1_ROOT/bin/busybox" "$@"; }
sh() { "$OD1_ROOT/bin/sh" "$@"; }
"""
NANDDUMP = """#!/bin/sh
out=/dev/stdout
while [ $# -gt 1 ]; do
	case $1 in
	-s) start=$2; shift ;;
	-l) length=$2; shift ;;
	-f) out=$2; shift ;;
	esac
	shift
done
root=${1%/dev/*}
echo "$start $length ${1##*/}" >> "$root/reads"
busybox dd if="$1" bs=4352 skip=$((start / 4096)) count=$((length / 4096)) 2> /dev/null > "$root/raw.$$"
[ ! -f "$root/ecc" ] || [ "${1##*/}" != mtd1 ] || echo "ECC: 1 uncorrectable bitflip(s) at offset $(busybox cat "$root/ecc")" >&2
if [ -f "$root/unstable" ] && [ "$start" -eq 0 ] && { [ ! -f "$root/only" ] || [ "$(busybox cat "$root/only")" = "${1##*/}" ]; }; then
	busybox head -c 16 /dev/urandom | busybox dd of="$root/raw.$$" bs=1 seek=4096 conv=notrunc 2> /dev/null
	[ "$(busybox cat "$root/unstable")" != ecc ] || echo 'ECC: 3 uncorrectable bitflip(s) at offset 0x00000000' >&2
fi
busybox cat "$root/raw.$$" > "$out"
busybox rm "$root/raw.$$"
"""


def noise(seed, size):
    return random.Random(seed).randbytes(size)


def raw(size):
    return size // PAGE * (PAGE + OOB)


class Device:
    def __init__(self, base):
        self.root = base / "root"
        self.port = base / "port"
        self.faults = {"up": [], "down": []}
        self.count = {"up": 0, "down": 0}
        self.damages = []
        self.returns = True
        self.stopping = False
        self.child = self.thread = None
        self.nand = {}
        for folder in ("bin", "run", "dev", "proc/sys/kernel/random"):
            (self.root / folder).mkdir(parents=True)
        (self.root / "proc/meminfo").write_text("MemTotal: 500000 kB\nMemAvailable: 400000 kB\n")
        self.busybox = shutil.which("busybox")
        for name in APPLETS:
            (self.root / "bin" / name).symlink_to(self.busybox)
        (self.root / "bin/sh").symlink_to("/bin/sh")
        (self.root / "shell").write_text(SHELL)
        for name, text in (("busybox", BUSYBOX % (" | ".join(USED_APPLETS), self.busybox)), ("nanddump", NANDDUMP), ("opendot-flash", (HERE / "opendot-flash.sh").read_text())):
            (self.root / "bin" / name).write_text(text)
            (self.root / "bin" / name).chmod(0o755)
        for index, blocks in BLOCKS.items():
            size = blocks * PEB
            entry = self.root / f"sys/class/mtd/mtd{index}"
            entry.mkdir(parents=True)
            for name, value in (("size", size), ("erasesize", PEB), ("writesize", PAGE), ("oobsize", OOB), ("flags", "0x0"), ("name", f"part{index}")):
                (entry / name).write_text(f"{value}\n")
            self.nand[index] = noise(index, raw(size))
            (self.root / f"dev/mtd{index}").write_bytes(self.nand[index])
        self.power()

    def power(self):
        shutil.rmtree(self.root / "run")
        (self.root / "run").mkdir()
        (self.root / "proc/sys/kernel/random/boot_id").write_text(f"{random.SystemRandom().randrange(1 << 64):016x}\n")

    def start(self):
        self.stopping = False
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()
        while not self.port.exists():
            time.sleep(0.01)

    def stop(self):
        self.stopping = True
        self.thread.join()

    def serve(self):
        while not self.stopping:
            self.session()
            if not self.returns:
                return

    def session(self):
        outer, slave = pty.openpty()
        tty.setraw(slave)
        inner, console = pty.openpty()
        self.child = subprocess.Popen(
            [self.busybox, "ash", "-i"], stdin=console, stdout=console, stderr=console, start_new_session=True, cwd="/",
            env={"PATH": str(self.root / "bin"), "OD1_ROOT": str(self.root), "PS1": "~ # ", "ENV": str(self.root / "shell")},
            preexec_fn=lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0))
        os.close(console)
        fresh = self.port.with_suffix(".new")
        fresh.symlink_to(os.ttyname(slave))
        waiting = {outer: b"", inner: b""}
        opened = False
        try:
            fresh.replace(self.port)
            while not self.stopping:
                readable, writable, _ = select.select([fd for fd, other in ((outer, inner), (inner, outer)) if len(waiting[other]) < 65536],
                                                      [fd for fd in waiting if waiting[fd]], [], 0.05)
                for fd in readable:
                    try:
                        data = os.read(fd, 65536)
                    except OSError as error:
                        raise EOFError from error
                    if fd == outer:
                        opened = True
                    way, other = ("up", inner) if fd == outer else ("down", outer)
                    if fd == inner and not opened:
                        continue
                    waiting[other] += self.pass_on(way, data)
                for fd in writable:
                    waiting[fd] = waiting[fd][os.write(fd, waiting[fd][:1024]):]
        except EOFError:
            pass
        finally:
            self.port.unlink(missing_ok=True)
            os.killpg(self.child.pid, signal.SIGHUP)
            for fd in (outer, slave, inner):
                os.close(fd)
            with contextlib.suppress(ProcessLookupError):
                os.killpg(self.child.pid, signal.SIGKILL)
            self.child.wait()

    def pass_on(self, way, data):
        start = self.count[way]
        self.count[way] += len(data)
        for fault in list(self.faults[way]):
            at, action = fault
            if at < self.count[way]:
                at = max(at - start, 0)
                self.faults[way].remove(fault)
                data = action(data, at)
        if way == "down" and self.damages:
            pattern, change, times = self.damages[0]
            data, hits = re.subn(pattern, change, data, count=1)
            if hits:
                self.damages[:1] = [(pattern, change, times - 1)] if times > 1 else []
        return data

    def damage(self, pattern, change, times=1):
        self.damages.append((pattern, change, times))

    def fault(self, way, after, action):
        self.faults[way].append((self.count[way] + after, action))


def flip(data, at):
    return data[:at] + bytes([data[at] ^ 1]) + data[at + 1:]


def lose(data, at):
    return data[:at] + data[at + 300:]


def garbage(data, at):
    return data[:at] + b"\xff\x00[  12.3] noise\r\n" + data[at:]


def drop(_data, _at):
    raise EOFError


class TransferTest(unittest.TestCase):
    def setUp(self):
        self.base = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.base)
        self.device = Device(self.base)
        self.device.start()
        self.addCleanup(self.device.stop)
        self.errors = ""
        for name, value in (("REPLY_WAIT", 2), ("SYNC_WAIT", 2), ("RECONNECT_WAIT", 5)):
            patch = mock.patch.object(transfer, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def run_tool(self, *arguments, status=0):
        out, errors = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(errors), self.assertRaises(SystemExit) as end:
            transfer.main(["--port", str(self.device.port), *map(str, arguments)])
        self.errors = errors.getvalue()
        code = end.exception.code
        if status == 1:
            self.assertIsInstance(code, str, out.getvalue() + self.errors)
            return code
        self.assertEqual(code, status, self.errors)
        return out.getvalue()

    def source(self, size=3 * MIB + 12345, name="cannoli-612.itb"):
        path = self.base / name
        path.write_bytes(noise(size, size))
        return path

    def remote(self, name):
        return self.device.root / "run/kit" / name

    def parts(self):
        folder = self.device.root / "run/od1/files/up"
        return list(folder.iterdir()) if folder.is_dir() else []

    def assert_uploaded(self, source, out):
        data = source.read_bytes()
        self.assertEqual(self.remote(source.name).read_bytes(), data)
        self.assertIn(f"VERIFIED /run/kit/{source.name} {len(data)} bytes {hashlib.sha256(data).hexdigest()}", out)
        self.assertEqual(self.parts(), [])

    def dump_folder(self):
        return self.base / "dump"

    def assert_dumped(self, chosen=tuple(BLOCKS)):
        folder = self.dump_folder()
        names = sorted(path.name for path in folder.iterdir())
        self.assertEqual(names, sorted(["SHA256SUMS", "manifest.json", *(f"mtd{index}.bin" for index in chosen)]))
        for index in chosen:
            self.assertEqual((folder / f"mtd{index}.bin").read_bytes(), (self.device.root / f"dev/mtd{index}").read_bytes())
        subprocess.run(["sha256sum", "--quiet", "-c", "SHA256SUMS"], cwd=folder, check=True)

    def test_the_echo_has_only_the_applets_of_the_flasher(self):
        echo = transfer.Echo(str(self.device.port))
        echo.connect()
        self.addCleanup(echo.close)
        (self.device.root / "run/applet.sh").write_text('busybox "$1" 2>&1\n')
        for command in ("busybox timeout 2>&1", "sh \"$OD1_ROOT\"/run/applet.sh timeout"):
            self.assertEqual(echo.shell(command), (127, "timeout: applet not found"))

    def test_check(self):
        out = self.run_tool("check")
        self.assertIn("UBI detached, opendot-flash is the one of this checkout", out)
        self.assertIn(f"mtd7 part7: {37 * PEB} bytes, {raw(37 * PEB)} with OOB", out)
        self.assertIn("VERIFIED 1 MiB of random data both ways", out)

    def test_upload(self):
        source = self.source(7 * MIB + 1)
        self.assert_uploaded(source, self.run_tool("put", source))
        self.assertEqual(self.remote(source.name).stat().st_mode & 0o777, 0o600)
        before = self.device.count["up"]
        self.assertIn("was already there", self.run_tool("put", source))
        self.assertLess(self.device.count["up"] - before, 20000)

    def test_upload_replaces_a_file_and_never_a_folder(self):
        source = self.source(1000)
        self.remote(source.name).parent.mkdir()
        self.remote(source.name).write_bytes(b"old")
        self.assert_uploaded(source, self.run_tool("put", source))
        self.remote("folder").mkdir()
        self.assertIn("could not be put in place", self.run_tool("put", source, "folder", status=1))
        self.assertEqual(list(self.remote("folder").iterdir()), [])

    def test_damaged_upload_is_repeated(self):
        for fault in (flip, lose, garbage):
            with self.subTest(fault.__name__):
                source = self.source(2 * MIB + 77, f"{fault.__name__}.itb")
                self.run_tool("check")
                self.device.fault("up", 700000, fault)
                out = self.run_tool("put", source)
                self.assert_uploaded(source, out)
                self.assertIn("were repeated", self.errors)

    def test_a_fault_anywhere_in_a_block_is_repeated(self):
        echo = transfer.Echo(str(self.device.port))
        echo.connect()
        self.addCleanup(echo.close)
        places = random.Random(1)
        for turn in range(45):
            fault = (flip, lose, garbage)[turn % 3]
            at = places.randrange(300 if turn % 2 else 350000)
            with self.subTest(fault=fault.__name__, at=at):
                data = noise(turn, 256 << 10)
                self.device.fault("up", at, fault)
                echo.put("up/block", 0, data)
                self.assertEqual((self.device.root / "run/od1/files/up/block").read_bytes(), data)
                self.device.fault("down", at, fault)
                self.assertEqual(echo.get("up/block", 0, len(data)), data)
                echo.remove("up/block")

    def test_the_echo_gives_up_a_block_that_stops(self):
        def pause(data, _at):
            time.sleep(28)
            return data
        source = self.source()
        self.run_tool("check")
        self.device.fault("up", 700000, pause)
        began = time.monotonic()
        self.assert_uploaded(source, self.run_tool("put", source))
        self.assertGreater(time.monotonic() - began, 28)
        self.assertIn("1 damaged blocks", self.errors)

    def test_upload_refuses_a_line_that_stays_bad(self):
        source = self.source()
        self.run_tool("check")
        for at in range(600000, 4000000, 50000):
            self.device.fault("up", at, flip)
        self.assertIn("5 repeats did not help", self.run_tool("put", source, status=1))
        self.assertFalse(self.remote(source.name).exists())
        self.device.faults["up"].clear()
        self.assert_uploaded(source, self.run_tool("put", source))
        self.assertIn("continuing at", self.errors)

    def test_upload_goes_on_after_a_short_drop(self):
        source = self.source()
        self.run_tool("check")
        self.device.fault("up", 1500000, drop)
        self.assert_uploaded(source, self.run_tool("put", source))
        self.assertIn("is gone, waiting", self.errors)
        self.assertIn("continuing at", self.errors)

    def test_upload_starts_again_after_a_restart_of_the_echo(self):
        source = self.source()
        self.run_tool("check")

        def restart(_data, _at):
            self.device.power()
            raise EOFError
        self.device.fault("up", 1500000, restart)
        self.assert_uploaded(source, self.run_tool("put", source))
        self.assertNotIn("continuing at", self.errors)

    def test_upload_continues_in_a_new_run(self):
        source = self.source()
        self.run_tool("check")
        self.device.returns = False
        self.device.fault("up", 2500000, drop)
        with mock.patch.object(transfer, "RECONNECT_WAIT", 1):
            self.assertIn("run the same command again", self.run_tool("put", source, status=1))
        self.assertFalse(self.remote(source.name).exists())
        self.device.returns = True
        self.device.start()
        before = self.device.count["up"]
        self.assert_uploaded(source, self.run_tool("put", source))
        self.assertIn("continuing at", self.errors)
        self.assertLess(self.device.count["up"] - before, 2600000)

    def test_upload_does_not_continue_a_damaged_part(self):
        source = self.source()
        part = self.device.root / "run/od1/files/up" / hashlib.sha256(source.read_bytes()).hexdigest()[:32]
        part.parent.mkdir(parents=True)
        part.write_bytes(b"x" * MIB)
        (part.parent / "stale").write_bytes(b"x")
        self.assert_uploaded(source, self.run_tool("put", source))
        self.assertNotIn("continuing at", self.errors)

    def test_upload_refuses_another_sha256(self):
        source = self.source()
        old = self.remote(source.name)
        old.parent.mkdir()
        old.write_bytes(b"old")
        self.run_tool("check")

        def change(data, _at):
            part = self.parts()[0]
            with open(part, "r+b") as file:
                file.write(b"changed")
            return data
        self.device.fault("up", 2000000, change)
        self.assertIn("nothing was kept", self.run_tool("put", source, status=1))
        self.assertEqual(old.read_bytes(), b"old")
        self.assertEqual(self.parts(), [])

    def test_upload_refuses(self):
        empty = self.base / "empty"
        empty.write_bytes(b"")
        self.assertIn("is empty", self.run_tool("put", empty, status=1))
        self.assertIn("does not exist", self.run_tool("put", self.base / "none", status=1))
        source = self.source(1000)
        for name in ("../x", "/etc/passwd", "a b", "a;b", "$x", ".x", "a'b", "a/../b", "a" * 101):
            self.assertIn("is not a usable name", self.run_tool("put", source, name, status=1))
        (self.device.root / "proc/meminfo").write_text("MemAvailable: 60000 kB\n")
        self.assertIn("too little for", self.run_tool("put", source, status=1))

    def test_folder(self):
        stage = self.base / "stage"
        (stage / "ota").mkdir(parents=True)
        for name in ("api.key", "name", "ota/device.seed", "ota/SHA256SUMS"):
            (stage / name).write_bytes(noise(name, 65))
        out = self.run_tool("put", stage)
        self.assertIn("holds exactly these 4 files", out)
        for name in ("api.key", "name", "ota/device.seed", "ota/SHA256SUMS"):
            self.assertEqual(self.remote(f"stage/{name}").read_bytes(), noise(name, 65))
        self.assertEqual(self.remote("stage/ota").stat().st_mode & 0o777, 0o700)
        self.run_tool("get", "stage", self.base / "back")
        subprocess.run(["diff", "-r", stage, self.base / "back"], check=True)
        self.remote("stage/ota/other").write_bytes(b"x")
        self.assertIn("also holds other files: stage/ota/other", self.run_tool("put", stage, status=1))
        (stage / "link").symlink_to("name")
        self.assertIn("is not a regular file", self.run_tool("put", stage, status=1))

    def big_remote(self, size=5 * MIB + 77):
        path = self.device.root / "run/before.tar"
        path.write_bytes(noise(size, size))
        return path.read_bytes()

    def test_download(self):
        data = self.big_remote()
        target = self.base / "before.tar"
        for fault in (None, flip, lose, garbage):
            with self.subTest(fault):
                self.run_tool("check")
                if fault:
                    self.device.fault("down", 1000000, fault)
                out = self.run_tool("get", "/run/before.tar", target)
                self.assertEqual(target.read_bytes(), data)
                self.assertEqual(target.stat().st_mode & 0o777, 0o600)
                self.assertIn(hashlib.sha256(data).hexdigest(), out)
                self.assertEqual("were repeated" in self.errors, bool(fault))
                self.assertIn("was already there", self.run_tool("get", "/run/before.tar", target))
                target.unlink()

    def test_download_continues_in_a_new_run(self):
        data = self.big_remote()
        target = self.base / "before.tar"
        self.run_tool("check")
        self.device.returns = False
        self.device.fault("down", 5000000, drop)
        with mock.patch.object(transfer, "RECONNECT_WAIT", 1):
            self.run_tool("get", "/run/before.tar", target, status=1)
        self.assertFalse(target.exists())
        self.device.returns = True
        self.device.start()
        before = self.device.count["down"]
        self.run_tool("get", "/run/before.tar", target)
        self.assertEqual(target.read_bytes(), data)
        self.assertLess(self.device.count["down"] - before, 4500000)

    def test_download_refuses(self):
        self.big_remote()
        target = self.base / "before.tar"
        target.write_bytes(b"other")
        self.assertIn("already exists and differs", self.run_tool("get", "/run/before.tar", target, status=1))
        self.assertEqual(target.read_bytes(), b"other")
        target.unlink()
        self.assertIn("is not a regular file on the Echo", self.run_tool("get", "/run/none", target, status=1))

        def change(data, _at):
            with open(self.device.root / "run/before.tar", "r+b") as file:
                file.write(b"changed")
            return data
        self.device.fault("down", 3000000, change)
        self.assertIn("nothing was kept", self.run_tool("get", "/run/before.tar", target, status=1))
        self.assertEqual([path.name for path in self.base.iterdir() if "before" in path.name], [])
        (self.base / ".git").mkdir()
        self.assertIn("inside the git work tree", self.run_tool("get", "/run/before.tar", target, status=1))

    def test_dump(self):
        out = self.run_tool("dump", self.dump_folder())
        self.assert_dumped()
        self.assertEqual(out.count("VERIFIED"), 8)
        self.assertNotIn("WARNING", out)
        self.assertEqual(self.dump_folder().stat().st_mode & 0o777, 0o700)
        self.assertEqual((self.dump_folder() / "mtd7.bin").stat().st_mode & 0o777, 0o600)
        self.assertFalse((self.device.root / "run/od1/files/chunk").exists())
        self.assertIn("already holds a finished dump", self.run_tool("dump", self.dump_folder(), status=1))

    def test_damaged_answers_are_noticed(self):
        for pattern, change, times in (
                (rb"OD1 (\w+ MTD 7)", rb"OD! \1", 1),
                (rb"OD1 \w+ MTD 7[^\n]*\n", b"", 1),
                (rb"OD1 \w+ MTD 3[^\n]*\n", b"", 2),
                (rb"(MTD 1) 524288", rb"\1 262144", 1),
                (rb"boot=", b"boo|=", 1),
                (rb" mem=", b" ", 1),
                (rb"attached=0", b"attached=1", 1)):
            with self.subTest(pattern):
                self.run_tool("check")
                self.device.damage(pattern, change, times)
                self.run_tool("dump", self.dump_folder())
                self.assertEqual(self.device.damages, [])
                self.assertIn("were repeated", self.errors)
                self.assert_dumped()
                shutil.rmtree(self.dump_folder())
        self.device.damage(rb"OD1 \w+ MTD 7[^\n]*\n", b"", 100)
        self.assertIn("did not name its 8 partitions", self.run_tool("dump", self.dump_folder(), status=1))
        self.assertFalse(self.dump_folder().exists())

    def test_damaged_answers_about_the_nand_are_noticed(self):
        (self.device.root / "ecc").write_text("0x40000")
        for pattern, change in (
                (rb"OD1 (\w+ ECC)", rb"OD! \1"),
                (rb"OD1 \w+ ECC[^\n]*\n", b""),
                (rb"ECC 0x40000", b"ECC 0x50000"),
                (rb"(OK 278528 )\w", rb"\1g"),
                (rb"(OK 557056 \w{63})(\w)", lambda found: found[1] + (b"0" if found[2] != b"0" else b"1"))):
            with self.subTest(pattern):
                self.run_tool("check")
                self.device.damage(pattern, change)
                chosen = 0 if b"278528" in pattern else 1
                out = self.run_tool("dump", self.dump_folder(), "--mtd", chosen)
                self.assertEqual(self.device.damages, [])
                self.assertIn("were repeated", self.errors)
                self.assertEqual("WARNING mtd1: uncorrectable bit errors at 0x40000\n" in out, chosen == 1)
                self.assert_dumped((chosen,))
                shutil.rmtree(self.dump_folder())

    def test_dump_of_one_partition(self):
        self.run_tool("dump", self.dump_folder(), "--mtd", 1)
        self.assert_dumped((1,))
        self.assertIn("the Echo has no mtd9", self.run_tool("dump", self.base / "other", "--mtd", 9, status=1))

    def test_damaged_dump_is_repeated(self):
        self.run_tool("check")
        for at, fault in ((900000, flip), (4000000, lose), (7000000, garbage), (9000000, drop)):
            self.device.fault("down", at, fault)
        self.run_tool("dump", self.dump_folder())
        self.assert_dumped()
        self.assertIn("were repeated", self.errors)
        self.assertIn("is gone, waiting", self.errors)

    def interrupted_dump(self):
        self.run_tool("check")
        self.device.returns = False
        self.device.fault("down", 12000000, drop)
        with mock.patch.object(transfer, "RECONNECT_WAIT", 1):
            self.run_tool("dump", self.dump_folder(), status=1)
        self.assertFalse((self.dump_folder() / "SHA256SUMS").exists())
        self.assertFalse((self.dump_folder() / "mtd7.bin").exists())
        self.device.returns = True
        self.device.power()
        self.device.start()

    def test_dump_continues_in_a_new_run(self):
        self.interrupted_dump()
        before = self.device.count["down"]
        self.run_tool("dump", self.dump_folder())
        self.assert_dumped()
        self.assertIn("continuing at", self.errors)
        self.assertLess(self.device.count["down"] - before, 9000000)

    def test_dump_does_not_trust_what_it_continues(self):
        self.interrupted_dump()
        part = self.dump_folder() / "mtd7.bin.part"
        with open(part, "r+b") as file:
            file.seek(raw(4 * MIB) + 5)
            file.write(b"changed")
        self.run_tool("dump", self.dump_folder())
        self.assert_dumped()
        self.assertNotIn("differs", self.errors)

    def test_dump_of_another_echo_keeps_the_earlier_one(self):
        self.run_tool("dump", self.dump_folder())
        (self.dump_folder() / "SHA256SUMS").unlink()
        before = {index: (self.device.root / f"dev/mtd{index}").read_bytes() for index in BLOCKS}
        for index in (1, 7):
            with open(self.device.root / f"dev/mtd{index}", "r+b") as file:
                file.write(b"another unit")
        self.assertIn("mtd1 is not what an earlier run saved", self.run_tool("dump", self.dump_folder(), status=1))
        self.assertFalse((self.dump_folder() / "SHA256SUMS").exists())
        for index, data in before.items():
            self.assertEqual((self.dump_folder() / f"mtd{index}.bin.part").read_bytes(), data)
            (self.device.root / f"dev/mtd{index}").write_bytes(data)
        self.run_tool("dump", self.dump_folder())
        self.assert_dumped()

    def test_dump_adds_nothing_of_another_echo(self):
        self.interrupted_dump()
        manifest = (self.dump_folder() / "manifest.json").read_text()
        node = self.device.root / "dev/mtd7"
        data = node.read_bytes()
        node.write_bytes(noise("another unit", len(data)))
        self.assertIn("mtd7 is not what an earlier run saved", self.run_tool("dump", self.dump_folder(), status=1))
        self.assertEqual((self.dump_folder() / "manifest.json").read_text(), manifest)
        node.write_bytes(data)
        self.run_tool("dump", self.dump_folder())
        self.assert_dumped()

    def test_dump_that_was_cut_while_it_finished(self):
        self.run_tool("dump", self.dump_folder())
        (self.dump_folder() / "SHA256SUMS").unlink()
        (self.dump_folder() / "mtd7.bin").rename(self.dump_folder() / "mtd7.bin.part")
        self.run_tool("dump", self.dump_folder())
        self.assert_dumped()

    def test_dump_refuses_a_nand_that_changes(self):
        (self.device.root / "unstable").write_text("silent")
        self.assertIn("mtd0.bin reads differently every time", self.run_tool("dump", self.dump_folder(), status=1))
        self.assertFalse((self.dump_folder() / "SHA256SUMS").exists())

    def test_dump_reports_uncorrectable_errors(self):
        (self.device.root / "unstable").write_text("ecc")
        out = self.run_tool("dump", self.dump_folder(), "--mtd", 0, "--mtd", 1, status=transfer.UNSTABLE)
        for name in ("mtd0", "mtd1"):
            self.assertIn(f"WARNING {name}: uncorrectable bit errors at 0x0", out)
            self.assertIn(f"UNSTABLE {self.dump_folder() / name}.bin", out)
            self.assertIn(f"WARNING {name}.bin: the pieces at 0x0 have uncorrectable errors and read differently each time", out)
        self.assertNotIn("VERIFIED", out)
        self.assertEqual((self.dump_folder() / "SHA256SUMS").read_text(), "")
        subprocess.run(["sha256sum", "--quiet", "-c", "UNSTABLE"], cwd=self.dump_folder(), check=True)

    def test_dump_separates_unstable_partitions(self):
        (self.device.root / "unstable").write_text("ecc")
        (self.device.root / "only").write_text("mtd4")
        out = self.run_tool("dump", self.dump_folder(), status=transfer.UNSTABLE)
        self.assertEqual((out.count("VERIFIED"), out.count("UNSTABLE")), (7, 1))
        listed = [line.split("  ")[1] for line in (self.dump_folder() / "SHA256SUMS").read_text().splitlines()]
        self.assertEqual(listed, [f"mtd{index}.bin" for index in BLOCKS if index != 4])
        for name in ("SHA256SUMS", "UNSTABLE"):
            subprocess.run(["sha256sum", "--quiet", "-c", name], cwd=self.dump_folder(), check=True)

    def test_dump_refuses(self):
        folder = self.dump_folder()
        ubi = self.device.root / "sys/class/ubi/ubi0"
        ubi.mkdir(parents=True)
        self.assertIn("UBI is attached", self.run_tool("dump", folder, status=1))
        shutil.rmtree(ubi)
        with mock.patch.object(shutil, "disk_usage", return_value=mock.Mock(free=70 * MIB)):
            self.assertIn("MiB are needed", self.run_tool("dump", folder, status=1))
        self.assertIn("holds a dump of other partitions", self.run_after_manifest(folder))
        (self.base / "used").mkdir()
        (self.base / "used/file").write_bytes(b"x")
        self.assertIn("is not empty", self.run_tool("dump", self.base / "used", status=1))
        (self.base / "repo/.git").mkdir(parents=True)
        self.assertIn("inside the git work tree", self.run_tool("dump", self.base / "repo/dump", status=1))

    def run_after_manifest(self, folder):
        self.interrupted_dump()
        return self.run_tool("dump", folder, "--mtd", 7, status=1)

    def test_no_flasher(self):
        self.assertIn("does not exist", self.tool_with_port(self.base / "none"))
        with mock.patch.object(transfer, "usb_ports", return_value=[]):
            self.assertIn("no serial port of the flasher found", self.tool_with_port(None))
        with mock.patch.object(transfer, "usb_ports", return_value=["/dev/a", "/dev/b"]):
            self.assertIn("choose one with --port: /dev/a /dev/b", self.tool_with_port(None))
        silent, slave = pty.openpty()
        try:
            with mock.patch.object(transfer, "SYNC_WAIT", 0.1):
                self.assertIn("no shell answers on", self.tool_with_port(os.ttyname(slave)))
        finally:
            os.close(silent)
            os.close(slave)

    def tool_with_port(self, port):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as end:
            transfer.main([*(["--port", str(port)] if port else []), "check"])
        return end.exception.code

    def test_stopped_by_the_user(self):
        source = self.source()
        self.run_tool("check")
        command = [sys.executable, "-B", HERE / "transfer.py", "--port", self.device.port, "put", source]
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as tool:
            while not self.parts():
                time.sleep(0.01)
            tool.send_signal(signal.SIGINT)
            errors = tool.communicate(timeout=30)[1]
        self.assertEqual(tool.returncode, 130)
        self.assertIn("the same command continues", errors)
        self.assert_uploaded(source, self.run_tool("put", source))


class BoundedReplyTest(unittest.TestCase):
    def setUp(self):
        self.echo = transfer.Echo("fake")
        self.echo.line = mock.Mock()
        for name, value in (("synchronize", None), ("start", "0a")):
            patch = mock.patch.object(transfer.Echo, name, return_value=value)
            patch.start()
            self.addCleanup(patch.stop)

    def endless(self, value):
        served = []

        def next_value(*_):
            served.append(None)
            if len(served) > 100000:
                raise AssertionError("the call has no end")
            return value
        return next_value

    def refused(self, reason, work):
        with self.assertRaisesRegex(transfer.Refused, reason):
            work()

    def test_empty_lines_without_end(self):
        self.echo.line.next.side_effect = self.endless("")
        with mock.patch.object(transfer.Echo, "answer", return_value=("DATA", ["64", "0" * 64])):
            self.refused("more data than expected", lambda: self.echo.get("out", 0, 64))

    def test_answers_without_end(self):
        with mock.patch.object(transfer.Echo, "answer", side_effect=self.endless(("MTD", []))):
            self.refused("more data than expected", lambda: self.echo.call("mtd"))

    def test_bad_blocks_without_end(self):
        entry = {"mtd": 7, "name": "ubi0", "size": 262144, "erase": 262144, "write": 4096, "oob": 256}
        with mock.patch.object(transfer.Echo, "answer", side_effect=self.endless(("ECC", ["0x0"]))):
            self.refused("more data than expected", lambda: self.echo.nand(entry, 0, 262144))

    def test_a_memory_size_of_thousands_of_digits(self):
        state = ["boot=1", "mem=" + "9" * 5000, "flash=" + "0" * 64, "attached=0", "rolling=none", "job=none"]
        with mock.patch.object(transfer.Echo, "call", return_value=(state, [])):
            self.refused("a damaged answer", self.echo.hello)

    def test_a_geometry_no_nand_has(self):
        lines = [("MTD", [str(index), "262144" + "0" * 4000, "262144", "1", "9" * 4000, "0x0", "part"]) for index in range(8)]
        with mock.patch.object(transfer.Echo, "call", return_value=([], lines)):
            self.refused("has a geometry that this program does not know", self.echo.partitions)

    def test_a_file_that_is_gone_before_its_hash(self):
        with mock.patch.object(transfer.Echo, "must"), mock.patch.object(transfer.Echo, "stat", return_value=None):
            self.refused("no longer has out", lambda: transfer.get_file(self.echo, "/run/kit/a", Path("unused")))
            self.refused("no longer has list", lambda: transfer.remote_list(self.echo, "/run/kit"))


if __name__ == "__main__":
    unittest.main()

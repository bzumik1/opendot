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
import socket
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
SCRIPT = (HERE / "opendot-flash.sh").read_text()
VOLUMES = {name: (int(index), int(blocks)) for name, index, blocks in
           (item.split(":") for item in re.search(r'VOLUMES="([^"]+)"', SCRIPT)[1].split())}
SMALL_LEB = 1024
USED_APPLETS = "awk base64 cat cut dd find grep head kill ln ls mkdir mv rm sed setsid sha256sum sort stty sync tail tr usleep wc".split()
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
        self.held = b""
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

    def volume(self, name):
        return self.root / f"dev/ubi0_{VOLUMES[name][0]}"

    def entry(self, name):
        return self.root / f"sys/class/ubi/ubi0_{VOLUMES[name][0]}"

    def attach(self, leb, confirm=True):
        (self.root / "sys/class/ubi/ubi0").mkdir(parents=True, exist_ok=True)
        for name, (index, blocks) in VOLUMES.items():
            entry = self.entry(name)
            entry.mkdir(exist_ok=True)
            for key, value in (("name", name), ("reserved_ebs", blocks), ("usable_eb_size", leb), ("upd_marker", 0), ("corrupted", 0)):
                (entry / key).write_text(f"{value}\n")
            node = self.volume(name)
            if name != "userdata" and (not node.exists() or node.stat().st_size != blocks * leb):
                node.write_bytes(noise(name, blocks * leb))
        if confirm:
            self.confirm()

    def confirm(self, unit=None):
        folder = self.root / "run/opendot-flash"
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "unit").write_text(f"{unit or self.fingerprint()}\n")

    def fingerprint(self):
        return hashlib.sha256(self.volume("idme_nand").read_bytes()).hexdigest()

    def power(self):
        shutil.rmtree(self.root / "sys/class/ubi", ignore_errors=True)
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
            started = b""
            while b"~ # " not in started:
                try:
                    started += os.read(inner, 65536)
                except OSError as error:
                    raise EOFError from error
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
        if way == "down":
            data, self.held = self.held + data, b""
        if way == "down" and self.damages:
            end = data.rfind(b"\n") + 1
            data, self.held = data[:end], data[end:]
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


class Bench(unittest.TestCase):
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

    def tree(self, folder):
        return sorted(path.relative_to(folder).as_posix() for path in folder.rglob("*"))

    def parts(self):
        folder = self.device.root / "run/od1/files/up"
        return list(folder.iterdir()) if folder.is_dir() else []

    def assert_uploaded(self, source, out):
        data = source.read_bytes()
        self.assertEqual(self.remote(source.name).read_bytes(), data)
        self.assertIn(f"VERIFIED /run/kit/{source.name} {len(data)} bytes {hashlib.sha256(data).hexdigest()}", out)
        self.assertEqual(self.parts(), [])

    def big_remote(self, size=5 * MIB + 77):
        path = self.device.root / "run/before.tar"
        path.write_bytes(noise(size, size))
        return path.read_bytes()

    def dump_folder(self):
        return self.base / "dump"

    def assert_dumped(self, chosen=tuple(BLOCKS)):
        folder = self.dump_folder()
        names = sorted(path.name for path in folder.iterdir())
        self.assertEqual(names, sorted(["SHA256SUMS", "manifest.json", *(f"mtd{index}.bin" for index in chosen)]))
        for index in chosen:
            self.assertEqual((folder / f"mtd{index}.bin").read_bytes(), (self.device.root / f"dev/mtd{index}").read_bytes())
        subprocess.run(["sha256sum", "--quiet", "-c", "SHA256SUMS"], cwd=folder, check=True)


class TransferTest(Bench):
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

    @unittest.skipUnless(Path("/proc/filesystems").is_file(), "needs the /proc of Linux")
    def test_download_of_a_file_without_a_stored_size(self):
        source = Path("/proc/filesystems")
        self.assertEqual(source.stat().st_size, 0)
        (self.device.root / "run/filesystems").symlink_to(source)
        target = self.base / "filesystems"
        self.run_tool("check")
        self.run_tool("get", "/run/filesystems", target)
        self.assertEqual(target.read_bytes(), source.read_bytes())

    def connected(self):
        echo = transfer.Echo(str(self.device.port))
        echo.connect()
        self.addCleanup(echo.close)
        files = self.device.root / "run/od1/files"
        files.mkdir(parents=True, exist_ok=True)
        return echo, files

    @unittest.skipUnless(Path("/proc/self/io").is_file(), "needs the /proc of Linux")
    def test_a_block_does_not_read_the_file_before_it(self):
        echo, files = self.connected()
        size = 32 * MIB
        with open(files / "big", "wb") as file:
            file.truncate(size)

        def read():
            return int(echo.must("busybox grep rchar /proc/$$/io").split()[1])

        before = read()
        echo.put("big", size, noise(1, 4096))
        self.assertLess(read() - before, size // 4)
        self.assertEqual((files / "big").stat().st_size, size + 4096)

    def test_a_wrong_stored_size_is_not_believed(self):
        echo, files = self.connected()
        wrapper = self.device.root / "bin/busybox"
        wrapper.write_text(wrapper.read_text().replace(
            "case $1 in", 'if [ "$1" = ls ]; then read -r lie < "$OD1_ROOT/lie"; echo "- 1 0 0 $lie"; exit; fi\ncase $1 in', 1))
        for turn, lie in enumerate((0, 50, 101, 5000)):
            with self.subTest(lie):
                (self.device.root / "lie").write_text(f"{lie}\n")
                target = files / f"f{turn}"
                target.write_bytes(bytes(100))
                if lie != 100:
                    with self.assertRaisesRegex(transfer.Refused, "E_OFFSET 100$"):
                        echo.put(target.name, lie, b"next")
                echo.put(target.name, 100, b"next")
                self.assertEqual(target.read_bytes(), bytes(100) + b"next")

    def test_a_wrong_size_at_the_end_is_refused(self):
        helper = self.base / "od1.sh"
        helper.write_text(transfer.HELPER.read_text().replace(
            "stored_size() {\n", 'stored_size() {\n\techo $(($(size_of "$1") - $(busybox cat "$OD1_ROOT/hidden" 2> /dev/null || echo 0)))\n\treturn\n', 1))
        patch = mock.patch.object(transfer, "HELPER", helper)
        patch.start()
        self.addCleanup(patch.stop)
        echo, files = self.connected()
        source = self.source(MIB)
        original = echo.put

        def put(name, offset, data):
            original(name, offset, data)
            if not offset:
                with open(files / name, "ab") as file:
                    file.write(b"x")
                (self.device.root / "hidden").write_text("1\n")

        echo.put = put
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaisesRegex(transfer.Refused, "differs.*nothing was kept"):
            transfer.put(echo, source, None)
        self.assertEqual(self.parts(), [])
        self.assertFalse(self.remote(source.name).exists())

    @unittest.skipUnless(Path("/proc/filesystems").is_file() and Path("/sys/devices/system/cpu/online").is_file(),
                         "needs the /proc and /sys of Linux")
    def test_upload_counts_a_file_without_a_stored_size(self):
        echo, files = self.connected()
        for name, source in (("proc", Path("/proc/filesystems")), ("sys", Path("/sys/devices/system/cpu/online"))):
            with self.subTest(name):
                length = len(source.read_bytes())
                self.assertNotEqual(source.stat().st_size, length)
                (files / name).symlink_to(source)
                with self.assertRaisesRegex(transfer.Refused, f"E_OFFSET {length}$"):
                    echo.put(name, 0, b"x")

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

    def repository(self):
        repo = self.base / "repo"
        (repo / ".git").mkdir(parents=True)
        (repo / "folder").mkdir()
        (repo / "file").write_bytes(b"kept")
        return repo

    def stage(self):
        stage = self.base / "stage"
        (stage / "ota").mkdir(parents=True)
        for name in ("api.key", "ota/device.seed"):
            (stage / name).write_bytes(noise(name, 65))
        self.run_tool("put", stage)

    def assert_kept_out(self, repo, source, target):
        before = self.tree(repo)
        local = self.tree(self.base)
        self.assertIn("inside the git work tree", self.run_tool("get", source, target, status=1))
        self.assertEqual(self.tree(repo), before)
        self.assertEqual(self.tree(self.base), local)
        self.assertEqual((repo / "file").read_bytes(), b"kept")
        self.assertFalse((self.device.root / "run/od1/files/out").is_symlink())

    def test_download_never_writes_into_a_repository_through_a_link(self):
        self.big_remote(1000)
        repo = self.repository()
        link = self.base / "link"
        for name, pointed, target in (
                ("a link in the parent", repo / "folder", link / "before.tar"),
                ("a link higher up", repo, link / "folder/new/before.tar"),
                ("the target is a link to a file", repo / "file", link),
                ("the target is a dangling link", repo / "missing", link),
                ("the target is a link to a folder", repo / "folder", link),
                ("the part is a link to a file", repo / "file", self.base / ".before.tar.part"),
                ("the part is a dangling link", repo / "missing", self.base / ".before.tar.part")):
            with self.subTest(name):
                made = target if target.name.startswith(".") else link
                made.symlink_to(pointed)
                self.assert_kept_out(repo, "/run/before.tar", self.base / "before.tar" if target.name.startswith(".") else target)
                made.unlink()
        inside = repo / "outward"
        inside.mkdir()
        (inside / "before.tar").symlink_to(self.base / "elsewhere")
        self.assert_kept_out(repo, "/run/before.tar", inside / "before.tar")

    def test_folder_download_never_writes_into_a_repository_through_a_link(self):
        self.stage()
        repo = self.repository()
        target, harmless = self.base / "back", self.base / "harmless"
        for name, path, pointed in (
                ("the target is a link to a folder", target, repo / "folder"),
                ("the target is a dangling link", target, repo / "missing"),
                ("a folder below is a link", target / "ota", repo / "folder"),
                ("a file is a link", target / "api.key", repo / "file"),
                ("a file is a dangling link", target / "ota/device.seed", repo / "missing"),
                ("a part is a link", target / ".api.key.part", repo / "file"),
                ("a part below is a dangling link", target / "ota/.device.seed.part", repo / "missing"),
                ("a link that the download does not need", target / "other", repo / "folder"),
                ("a link behind a harmless link", harmless / "device.seed", repo / "file")):
            with self.subTest(name):
                shutil.rmtree(target, ignore_errors=True)
                shutil.rmtree(harmless, ignore_errors=True)
                path.parent.mkdir(parents=True, exist_ok=True)
                if path.parent == harmless:
                    target.mkdir()
                    (target / "ota").symlink_to(harmless)
                path.symlink_to(pointed)
                self.assert_kept_out(repo, "stage", target)
                if path == target:
                    target.unlink()

    def test_download_through_links_to_harmless_places(self):
        data = self.big_remote(1000)
        self.stage()
        for name in ("real", "kept", "below"):
            (self.base / name).mkdir()
        (self.base / "link").symlink_to(self.base / "real")
        self.run_tool("get", "/run/before.tar", self.base / "link/before.tar")
        self.assertEqual((self.base / "real/before.tar").read_bytes(), data)
        (self.base / "folder").symlink_to(self.base / "kept")
        (self.base / "kept/ota").symlink_to(self.base / "below")
        self.run_tool("get", "stage", self.base / "folder")
        self.assertEqual((self.base / "kept/api.key").read_bytes(), noise("api.key", 65))
        self.assertEqual((self.base / "below/device.seed").read_bytes(), noise("ota/device.seed", 65))

    def test_download_does_not_write_into_a_part_with_another_name(self):
        self.big_remote(1000)
        (self.base / "other").write_bytes(b"kept")
        os.link(self.base / "other", self.base / ".before.tar.part")
        self.assertIn("is not a regular file", self.run_tool("get", "/run/before.tar", self.base / "before.tar", status=1))
        self.assertEqual((self.base / "other").read_bytes(), b"kept")

    def test_dump_never_writes_into_a_repository_through_a_link(self):
        repo, folder = self.repository(), self.dump_folder()
        folder.mkdir(parents=True, exist_ok=True)
        for name in ("mtd0.bin.part", "mtd0.bin", "manifest.json", "manifest.json.new"):
            for pointed in ("file", "missing"):
                with self.subTest(name=name, pointed=pointed):
                    (folder / name).symlink_to(repo / pointed)
                    kept = {str(path): path.is_file() and path.read_bytes() for path in repo.rglob("*")}
                    self.assertIn("holds a symbolic link", self.run_tool("dump", folder, status=1))
                    self.assertEqual({str(path): path.is_file() and path.read_bytes() for path in repo.rglob("*")}, kept)
                    (folder / name).unlink()

    def test_unfinished_dump_never_continues_through_a_link(self):
        repo, folder = self.repository(), self.dump_folder()
        self.run_tool("dump", folder)
        (folder / "SHA256SUMS").unlink()
        (folder / "mtd0.bin").unlink()
        for name in ("mtd0.bin.part", "mtd0.bin"):
            for pointed in ("file", "missing"):
                with self.subTest(name=name, pointed=pointed):
                    (folder / name).symlink_to(repo / pointed)
                    kept = {str(path): path.is_file() and path.read_bytes() for path in repo.rglob("*")}
                    self.assertIn("holds a symbolic link", self.run_tool("dump", folder, status=1))
                    self.assertEqual({str(path): path.is_file() and path.read_bytes() for path in repo.rglob("*")}, kept)
                    (folder / name).unlink()
        self.run_tool("dump", folder)
        self.assert_dumped()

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


class SaveBench(Bench):
    leb, piece = SMALL_LEB, 64

    def setUp(self):
        super().setUp()
        for name, value in (("LEB", self.leb), ("SAVE_LEBS", self.piece)):
            patch = mock.patch.object(transfer, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        self.device.attach(self.leb)
        self.folder = self.base / "save"
        self.original = self.contents()

    def contents(self):
        return {name: self.device.volume(name).read_bytes() for name in VOLUMES if name != "userdata"}

    def chunk(self):
        return self.device.root / "run/od1/files/chunk"

    def assert_saved(self, names=transfer.SAVED, folder=None):
        folder = folder or self.folder
        self.assertEqual(sorted(path.name for path in folder.iterdir()),
                         sorted(["SHA256SUMS", "save.json", "unit", *(f"{name}.bin" for name in names)]))
        for name in names:
            self.assertEqual((folder / f"{name}.bin").read_bytes(), self.original[name], name)
        listed = [line.split("  ")[1] for line in (folder / "SHA256SUMS").read_text().splitlines()]
        self.assertEqual(listed, [*(f"{name}.bin" for name in names), "unit"])
        self.assertEqual((folder / "unit").read_text(),
                         hashlib.sha256(f"opendot-save {self.device.fingerprint()}".encode()).hexdigest() + "\n")
        subprocess.run(["sha256sum", "--quiet", "-c", "SHA256SUMS"], cwd=folder, check=True)
        self.assertEqual(folder.stat().st_mode & 0o777, 0o700)
        for path in folder.iterdir():
            self.assertEqual(path.stat().st_mode & 0o777, 0o600, path.name)
        self.assertFalse(self.chunk().exists())

    def assert_refused(self, reason, *arguments, folder=None):
        folder = folder or self.folder
        before = self.tree(folder) if folder.is_dir() else None
        self.chunk().unlink(missing_ok=True)
        self.assertIn(reason, self.run_tool("save", folder, *arguments, status=1))
        self.assertEqual(self.tree(folder) if folder.is_dir() else None, before)
        self.assertFalse(self.chunk().exists())


class SaveTest(SaveBench):
    def test_the_layout_is_the_one_of_opendot_flash(self):
        self.assertEqual(transfer.LAYOUT, {name: VOLUMES[name] for name in ("idme_nand", *transfer.SAVED)})
        self.assertIn("\nLEB=258048\n", SCRIPT)
        self.assertIn("\nUNIT=$RUN/unit\n", SCRIPT)
        self.assertEqual(transfer.SAVED, ("boot_a", "boot_b", "system_a", "system_b", "cache", "uboot_a", "uboot_b"))

    def test_save(self):
        stamps = {name: self.device.volume(name).stat().st_mtime_ns for name in self.original}
        out = self.run_tool("save", self.folder)
        self.assert_saved()
        self.assertEqual(out.splitlines(), [f"VERIFIED {name} {len(self.original[name])} {hashlib.sha256(self.original[name]).hexdigest()}"
                                            for name in transfer.SAVED])
        self.assertEqual(self.contents(), self.original)
        self.assertEqual({name: self.device.volume(name).stat().st_mtime_ns for name in self.original}, stamps)
        unit = self.device.fingerprint()
        for text in (out, self.errors, *(path.read_bytes().decode("latin-1") for path in self.folder.iterdir())):
            self.assertNotIn(unit, text)
        self.assertEqual(json.loads((self.folder / "save.json").read_text())["unit"],
                         hashlib.sha256(f"opendot-save {unit}".encode()).hexdigest())
        self.assert_refused("already holds a finished save")

    def test_save_of_named_volumes(self):
        out = self.run_tool("save", self.folder, "cache", "boot_a", "cache")
        self.assert_saved(("boot_a", "cache"))
        self.assertEqual(out.count("VERIFIED"), 2)
        for name in ("userdata", "idme_nand", "nothing"):
            self.assert_refused(f"not {name}", name, folder=self.base / "other")

    def cut_save(self, *arguments, after=300000):
        self.run_tool("check")
        self.device.returns = False
        self.device.fault("down", after, drop)
        with mock.patch.object(transfer, "RECONNECT_WAIT", 1):
            self.assertIn("run the same command again", self.run_tool("save", self.folder, *arguments, status=1))
        self.assertFalse((self.folder / "SHA256SUMS").exists())
        self.device.returns = True
        self.device.start()

    def test_save_goes_on_after_a_lost_line(self):
        self.run_tool("check")
        self.device.fault("down", 300000, drop)
        self.run_tool("save", self.folder)
        self.assertIn("is gone, waiting", self.errors)
        self.assert_saved()

    def test_save_continues_in_a_new_run(self):
        self.cut_save()
        self.assertTrue(list(self.folder.glob("*.part")))
        self.run_tool("save", self.folder)
        self.assertGreater(int(re.search(r"continuing at (\d+) of", self.errors)[1]), 100000)
        self.assert_saved()

    def test_save_continues_after_ctrl_c(self):
        write_at, calls = transfer.write_at, []

        def stop(*arguments):
            calls.append(arguments)
            if len(calls) == 8:
                raise KeyboardInterrupt
            write_at(*arguments)
        with mock.patch.object(transfer, "write_at", stop):
            self.run_tool("save", self.folder, status=130)
        self.assertIn("the same command continues", self.errors)
        self.assertFalse(self.chunk().exists())
        self.assertFalse((self.folder / "SHA256SUMS").exists())
        self.run_tool("save", self.folder)
        self.assertIn("continuing at", self.errors)
        self.assert_saved()

    def test_save_does_not_trust_what_it_continues(self):
        self.cut_save()
        part = self.folder / "boot_a.bin"
        if not part.exists():
            part = self.folder / "boot_a.bin.part"
        with open(part, "r+b") as file:
            file.seek(20000)
            file.write(b"changed")
        self.run_tool("save", self.folder)
        self.assert_saved()

    def test_damaged_save_is_repeated(self):
        self.run_tool("check")
        for at, fault in ((30000, flip), (200000, lose), (500000, garbage), (900000, drop)):
            self.device.fault("down", at, fault)
        self.run_tool("save", self.folder)
        self.assertEqual(self.device.faults["down"], [])
        self.assertIn("were repeated", self.errors)
        self.assert_saved()

    def test_save_repeats_a_piece_that_changed_in_ram(self):
        fetch, spoiled = transfer.fetch, []

        def spoil(echo, name, size):
            if not spoiled:
                spoiled.append(name)
                with open(self.chunk(), "r+b") as file:
                    file.write(b"changed")
            return fetch(echo, name, size)
        with mock.patch.object(transfer, "fetch", spoil):
            self.run_tool("save", self.folder)
        self.assertEqual(spoiled, ["chunk"])
        self.assertIn("were repeated", self.errors)
        self.assert_saved()

    def test_save_never_mixes_two_starts_of_the_echo(self):
        def restart(attached):
            def action(_data, _at):
                self.device.power()
                if attached:
                    self.device.attach(self.leb)
                raise EOFError
            return action
        for attached, reason in ((True, "from an earlier start of the Echo"), (False, "UBI is not attached")):
            with self.subTest(attached=attached):
                self.device.attach(self.leb)
                folder = self.base / f"restart-{attached}"
                self.run_tool("check")
                self.device.fault("down", 300000, restart(attached))
                self.assertIn(reason, self.run_tool("save", folder, status=1))
                self.assertFalse((folder / "SHA256SUMS").exists())
                self.device.attach(self.leb)
                before = self.tree(folder)
                self.assertIn("from an earlier start of the Echo", self.run_tool("save", folder, status=1))
                self.assertEqual(self.tree(folder), before)
                self.run_tool("save", self.base / f"new-{attached}")
                self.assert_saved(folder=self.base / f"new-{attached}")

    def during(self, action, name="cache"):
        volume_hash = transfer.volume_hash

        def changed(echo, volume):
            if volume == name:
                action()
            return volume_hash(echo, volume)
        return mock.patch.object(transfer, "volume_hash", changed)

    def test_save_notices_a_restart_that_kept_the_line(self):
        boot = self.device.root / "proc/sys/kernel/random/boot_id"
        with self.during(lambda: boot.write_text("0123456789abcdef\n")):
            self.assertIn("the Echo restarted during the save", self.run_tool("save", self.folder, status=1))
        self.assertFalse((self.folder / "SHA256SUMS").exists())

    def test_save_refuses_a_volume_that_reads_differently_the_second_time(self):
        node = self.device.volume("system_b")
        with self.during(lambda: node.write_bytes(noise("written", len(self.original["system_b"]))), "system_b"):
            self.assertIn("system_b on the Echo does not read the same", self.run_tool("save", self.folder, status=1))
        self.assertFalse((self.folder / "SHA256SUMS").exists())
        self.assertFalse((self.folder / "system_b.bin").exists())
        self.assertEqual((self.folder / "system_b.bin.part").read_bytes(), self.original["system_b"])
        self.assertFalse(self.chunk().exists())
        self.assertIn("system_b on the Echo does not read the same", self.run_tool("save", self.folder, status=1))
        self.original = self.contents()
        self.run_tool("save", self.base / "new")
        self.assert_saved(folder=self.base / "new")

    def test_save_repeats_a_damaged_hash_of_a_volume(self):
        self.run_tool("check")
        damaged = []

        def spoil():
            if not damaged:
                damaged.append(True)
                self.device.damage(rb"(OD1C\w+\.0\.)[0-9a-f]{64}\.", rb"\g<1>" + b"0" * 64 + b".")
        with self.during(spoil, "boot_a"):
            self.run_tool("save", self.folder)
        self.assertEqual(self.device.damages, [])
        self.assert_saved()

    def test_save_checks_an_earlier_volume_again(self):
        self.cut_save(after=900000)
        self.assertTrue((self.folder / "boot_a.bin.part").exists())
        self.device.volume("boot_a").write_bytes(noise("written", len(self.original["boot_a"])))
        self.assertIn("boot_a on the Echo does not read the same", self.run_tool("save", self.folder, status=1))
        self.assertFalse((self.folder / "SHA256SUMS").exists())

    def test_save_notices_a_marker_at_the_end(self):
        marker = self.device.entry("boot_a") / "upd_marker"
        with self.during(lambda: marker.write_text("1\n")):
            self.assertIn("upd_marker of boot_a is 1", self.run_tool("save", self.folder, status=1))
        self.assertFalse((self.folder / "SHA256SUMS").exists())

    def test_save_refuses_the_state_of_the_echo(self):
        ubi = self.device.root / "sys/class/ubi"
        job = self.device.root / "run/od1/job"

        def write(name, key, value):
            (self.device.entry(name) / key).write_text(f"{value}\n")
        for reason, spoil in (
                ("UBI is not attached", lambda: shutil.rmtree(ubi)),
                ("its result was not collected", lambda: job.mkdir(parents=True)),
                ("no unit is confirmed", lambda: (self.device.root / "run/opendot-flash/unit").unlink()),
                ("not the unit that was confirmed", lambda: self.device.confirm("0" * 64)),
                ("not the unit that was confirmed", lambda: self.device.volume("idme_nand").write_bytes(noise("other", self.leb))),
                ("idme_nand cannot be read in full", lambda: self.device.volume("idme_nand").write_bytes(b"short")),
                ("0 volumes named boot_b", lambda: write("boot_b", "name", "other")),
                ("2 volumes named cache", lambda: write("persist", "name", "cache")),
                ("0 volumes named idme_nand", lambda: write("idme_nand", "name", "other")),
                ("the id of boot_a is 8, not 7", lambda: (write("boot_a", "name", "boot_b"), write("boot_b", "name", "boot_a"))),
                ("reserved_ebs of system_a is 507, not 508", lambda: write("system_a", "reserved_ebs", 507)),
                ("usable_eb_size of cache is 4096, not 1024", lambda: write("cache", "usable_eb_size", 4096)),
                ("upd_marker of system_b is 1, not 0", lambda: write("system_b", "upd_marker", 1)),
                ("corrupted of boot_b is 1, not 0", lambda: write("boot_b", "corrupted", 1))):
            with self.subTest(reason):
                shutil.rmtree(ubi, ignore_errors=True)
                shutil.rmtree(job, ignore_errors=True)
                self.device.volume("idme_nand").write_bytes(self.original["idme_nand"])
                self.device.attach(self.leb)
                self.device.confirm()
                spoil()
                self.assert_refused(reason)
                self.assertFalse(self.folder.exists())

    def test_save_refuses_the_folder(self):
        repo = self.base / "repo"
        (repo / ".git").mkdir(parents=True)
        (self.base / "into").symlink_to(repo)
        (self.base / "dangling").symlink_to(repo / "missing")
        for folder in (repo / "save", self.base / "into", self.base / "into/save", self.base / "dangling"):
            with self.subTest(folder):
                self.assert_refused("inside the git work tree", folder=folder)
        self.assertEqual(self.tree(repo), [".git"])
        self.folder.mkdir()
        (self.folder / "file").write_bytes(b"x")
        self.assert_refused("is not empty and holds no unfinished save")
        (self.base / "a-file").write_bytes(b"x")
        self.assert_refused("is not a folder", folder=self.base / "a-file")
        (self.folder / "file").unlink()
        with mock.patch.object(shutil, "disk_usage", return_value=mock.Mock(free=64 * MIB + 1000)):
            self.assert_refused("MiB are needed")
            self.assert_refused("MiB are needed", folder=self.base / "new")
        self.assertFalse((self.base / "new").exists())
        self.folder.chmod(0o755)
        self.run_tool("save", self.folder)
        self.assert_saved()

    def test_save_refuses_an_unfinished_save_that_is_not_its_own(self):
        self.cut_save()
        self.device.fault("down", 0, lambda data, _at: data)
        repo = self.base / "repo"
        (repo / ".git").mkdir(parents=True)
        (repo / "file").write_bytes(b"kept")
        for name in ("system_b.bin.part", "cache.bin", "save.json.new", "SHA256SUMS.new", "SHA256SUMS"):
            with self.subTest(name):
                (self.folder / name).unlink(missing_ok=True)
                (self.folder / name).symlink_to(repo / "file")
                self.assert_refused("already holds a finished save" if name == "SHA256SUMS" else "holds no unfinished save")
                (self.folder / name).unlink()
        self.assertEqual((repo / "file").read_bytes(), b"kept")
        (self.folder / "stranger").write_bytes(b"x")
        self.assert_refused("holds no unfinished save")
        (self.folder / "stranger").unlink()
        self.assert_refused("of other volumes", "cache")
        manifest = (self.folder / "save.json").read_bytes()
        for damaged in (b"{", b"[]", b"{}", manifest.replace(b'"cache": []', b'"cache": ["x"]')):
            (self.folder / "save.json").write_bytes(damaged)
            self.assert_refused("is damaged")
        (self.folder / "save.json").write_bytes(manifest)
        self.device.volume("idme_nand").write_bytes(noise("other unit", self.leb))
        self.device.confirm()
        self.assert_refused("of another unit")
        self.device.volume("idme_nand").write_bytes(self.original["idme_nand"])
        self.device.confirm()
        self.run_tool("save", self.folder)
        self.assert_saved()


class RealSizeSaveTest(SaveBench):
    leb, piece = 258048, 16

    def test_save_with_the_real_sizes(self):
        self.run_tool("save", self.folder, "cache")
        self.assert_saved(("cache",))
        self.assertEqual((self.folder / "cache.bin").stat().st_size, 20 * self.leb)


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

    def test_a_list_of_any_size(self):
        with mock.patch.object(transfer.Echo, "must"), \
                mock.patch.object(transfer.Echo, "stat", return_value=(transfer.LIST_LIMIT + 1, "0" * 64)), \
                mock.patch.object(transfer, "fetch", side_effect=AssertionError("the list was fetched")):
            self.refused("more than", lambda: transfer.remote_list(self.echo, "/run/kit"))


class FloodTest(unittest.TestCase):
    def setUp(self):
        patch = mock.patch.object(transfer, "REPLY_WAIT", 0.2)
        patch.start()
        self.addCleanup(patch.stop)
        self.line = transfer.Line.__new__(transfer.Line)
        self.line.name, self.line.lines, self.line.tail, self.line.taken = "fake", transfer.deque(), b"", 0
        self.line.fd, self.far = (end.detach() for end in socket.socketpair())
        for end in (self.line.fd, self.far):
            self.addCleanup(os.close, end)
        os.set_blocking(self.line.fd, False)
        os.set_blocking(self.far, False)
        self.most, self.writes, self.stop = 0, 0, time.monotonic() + 10
        self.noise = b"noise\n" * 100
        self.wait = self.line.wait
        self.line.wait = self.flood

    def flood(self, writing, timeout):
        self.assertLess(time.monotonic(), self.stop, "the call has no end")
        self.most = max(self.most, len(self.line.lines))
        time.sleep(0.001)
        with contextlib.suppress(BlockingIOError):
            os.write(self.far, self.noise)
        self.writes -= writing
        return self.wait(False, timeout)[0], [self.line.fd] if writing and self.writes >= 0 else []

    def test_drain_ends(self):
        with self.assertRaisesRegex(transfer.Noise, "does not stop sending"):
            self.line.drain()
        self.assertEqual(self.most, 0)

    def test_send_ends(self):
        with mock.patch.object(transfer, "MIB", 1 << 30), \
                self.assertRaisesRegex(transfer.Noise, "takes no more data"):
            self.line.send(b"text\n")

    def test_send_keeps_a_limited_amount(self):
        with mock.patch.object(transfer, "MIB", 5000), mock.patch.object(transfer, "REPLY_WAIT", 5), \
                self.assertRaisesRegex(transfer.Noise, "sends without being asked"):
            self.line.send(b"text\n")
        self.assertLess(self.most, 1100)

    def test_a_line_without_an_end(self):
        self.noise = b"x" * 600
        with mock.patch.object(transfer, "MIB", 5000), \
                self.assertRaisesRegex(transfer.Noise, "a line without an end"):
            self.line.next(time.monotonic() + 5)

    def test_next_ends_without_an_answer(self):
        def silence(writing, timeout):
            self.assertLess(time.monotonic(), self.stop, "the call has no end")
            time.sleep(0.001)
            return [], []
        self.line.wait, self.stop = silence, time.monotonic() + 2
        with self.assertRaisesRegex(transfer.Noise, "no answer in time"):
            self.line.next(time.monotonic() + 0.2)

    def test_abort_is_short(self):
        echo = transfer.Echo()
        echo.line = self.line
        for writes in range(3):
            self.writes, began = writes, time.monotonic()
            self.stop = began + 10
            with self.subTest(writes), mock.patch.object(transfer, "MIB", 1 << 30), \
                    mock.patch.object(transfer, "REPLY_WAIT", 30), mock.patch.object(transfer, "ABORT_WAIT", 0.2):
                echo.abort()
                self.assertLess(time.monotonic() - began, 3)

    def test_no_shell_answers(self):
        echo = transfer.Echo()
        echo.line = self.line
        with self.assertRaisesRegex(transfer.Refused, "no shell answers on fake"):
            echo.synchronize()
        echo.abort()


class PrintableTest(unittest.TestCase):
    def test_no_control_characters_in_a_partition_name(self):
        echo = mock.Mock()
        echo.lasting.side_effect = lambda work: work()
        echo.hello.return_value = {"flash": "", "mem": "2048", "attached": "0"}
        echo.partitions.return_value = [{"mtd": 1, "name": "\x1b]0;x\x07", "size": 131072, "write": 2048, "oob": 64}]
        echo.remove.side_effect = transfer.Refused("enough")
        with contextlib.redirect_stdout(io.StringIO()) as shown, self.assertRaisesRegex(transfer.Refused, "enough"):
            transfer.check(echo)
        self.assertIn("mtd1 ?]0;x?: 131072 bytes", shown.getvalue())

    def test_no_control_characters_of_the_echo(self):
        with mock.patch.object(transfer, "check", side_effect=transfer.Refused("the id is \x1b]0;x\x07\x9b2J\r\n, not 4")), \
                self.assertRaises(SystemExit) as stopped:
            transfer.main(["check"])
        self.assertEqual(stopped.exception.code, "transfer: FAILED: the id is ?]0;x??2J??, not 4")


if __name__ == "__main__":
    unittest.main()

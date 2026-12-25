#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
import base64
from collections import deque
import contextlib
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import select
import shutil
import stat
import sys
import termios
import time

HELPER = Path(__file__).resolve().parents[2] / "web-flasher/shared/od1.sh"
FLASH_TOOL = Path(__file__).resolve().parent / "opendot-flash.sh"
VENDOR, PRODUCT = "0525", "a4a7"
KIT = "/run/kit"
OD1 = '"$OD1_ROOT"/run/od1'
LINE_LIMIT, LINE_DATA = 512, 508
PUT, GET, PIECE = 256 << 10, 1 << 20, 4 << 20
MIB = 1 << 20
TARGET_SPARE = 64 * MIB
HOST_SPARE = 64 * MIB
RETRIES = 5
REPEATED = {"E_HASH", "E_LINE", "E_TIMEOUT"}
ABORT_WAIT, SYNC_WAIT, REPLY_WAIT, HASH_WAIT, NAND_WAIT = 3, 3, 30, 120, 1800
RECONNECT_WAIT = 60
NAME = re.compile(r"[A-Za-z0-9_+-][A-Za-z0-9._+-]*(?:/[A-Za-z0-9_+-][A-Za-z0-9._+-]*)*")
SHA = re.compile(r"[0-9a-f]{64}")
UNSTABLE = 3
PARTITIONS = 8
LEB, SAVE_LEBS = 258048, 16
LAYOUT = {"idme_nand": (4, 1), "boot_a": (7, 53), "boot_b": (8, 53), "system_a": (9, 508), "system_b": (10, 508), "cache": (11, 20),
          "uboot_a": (0, 4), "uboot_b": (1, 4)}
SAVED = ("boot_a", "boot_b", "system_a", "system_b", "cache", "uboot_a", "uboot_b")
UNIT_LABEL = "opendot-save"
INFO_LINES = 64
GEOMETRY_LIMIT = 1 << 32
LIST_LIMIT = 16 * MIB
ECC_TEXT = "uncorrectable bitflip(s) at offset "


class Refused(Exception):
    def __init__(self, reason, code=None):
        super().__init__(reason)
        self.code = code


class Noise(Exception):
    pass


class Lost(Exception):
    pass


def printable(text):
    return "".join(letter if letter.isprintable() else "?" for letter in str(text))


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def hash_file(path, limit=None):
    digest, done = hashlib.sha256(), 0
    with open(path, "rb") as file:
        while limit is None or done < limit:
            data = file.read(MIB if limit is None else min(MIB, limit - done))
            if not data:
                break
            digest.update(data)
            done += len(data)
    return done, digest.hexdigest()


def sync_folder(path):
    folder = os.open(path, os.O_RDONLY)
    try:
        os.fsync(folder)
    finally:
        os.close(folder)


def write_whole(path, text):
    fresh = path.with_name(path.name + ".new")
    with open(fresh, "w", encoding="ascii") as file:
        file.write(text)
        file.flush()
        os.fsync(file.fileno())
    os.replace(fresh, path)
    sync_folder(path.parent)


def outside_git(path):
    for folder in (path, *path.parents):
        if (folder / ".git").exists():
            raise Refused(f"{path} is inside the git work tree {folder}, choose a folder outside it")


def real(path):
    return Path(os.path.realpath(path))


def part_of(path):
    return path.with_name(f".{path.name}.part")


def private_target(path):
    for place in (path.parent, path, part_of(path)):
        outside_git(real(place))


def links_below(folder):
    for found, folders, files in os.walk(folder):
        for name in folders + files:
            path = Path(found, name)
            if path.is_symlink():
                yield path


def recover_part(part, final, digests, length):
    if final.exists() and not part.exists():
        final.rename(part)
    with contextlib.suppress(FileExistsError):
        os.close(os.open(part, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
    good = 0
    with open(part, "r+b") as file:
        for index, digest in enumerate(digests):
            if sha256(file.read(length(index))) != digest:
                break
            good += 1
        file.truncate(sum(length(index) for index in range(good)))
    return good


def write_at(path, offset, data):
    with open(path, "r+b") as file:
        file.seek(offset)
        file.write(data)
        file.flush()
        os.fsync(file.fileno())


def need_space(folder, size):
    free = shutil.disk_usage(folder).free
    if free < size + HOST_SPARE:
        raise Refused(f"{folder} has {free // MIB} MiB free, {(size + HOST_SPARE) // MIB + 1} MiB are needed")


def usb_ports():
    if sys.platform == "darwin":
        return sorted(str(path) for path in Path("/dev").glob("cu.usbmodem*"))
    found = []
    for tty in sorted(Path("/sys/class/tty").glob("ttyACM*")):
        usb = (tty / "device").resolve().parent
        try:
            ids = [(usb / name).read_text().strip() for name in ("idVendor", "idProduct")]
        except OSError:
            continue
        if ids == [VENDOR, PRODUCT]:
            found.append(f"/dev/{tty.name}")
    return found


class Progress:
    def __init__(self, label, total, done=0):
        self.label, self.total, self.first, self.done = label, total, done, done
        self.began = time.monotonic()
        self.shown = None
        self.live = sys.stderr.isatty()
        self.show()

    def add(self, count):
        self.done += count
        self.show()

    def show(self):
        percent = 100 * self.done // self.total if self.total else 100
        now = time.monotonic()
        if self.live:
            if self.shown and now - self.shown < 0.2 and self.done < self.total:
                return
            self.shown = now
        elif self.shown is not None and percent // 10 == self.shown // 10:
            return
        else:
            self.shown = percent
        rate = (self.done - self.first) / max(now - self.began, 0.001)
        left = f", {round((self.total - self.done) / rate)} s left" if rate and self.done < self.total else ""
        text = f"{self.label}: {percent} %, {self.done / MIB:.1f} of {self.total / MIB:.1f} MiB, {rate / MIB:.2f} MiB/s{left}"
        print(f"\r\033[K{text}" if self.live else text, end="" if self.live else "\n", file=sys.stderr, flush=True)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.live:
            print(file=sys.stderr, flush=True)


class Line:
    def __init__(self, name):
        self.name, self.lines, self.tail, self.taken = name, deque(), b"", 0
        try:
            self.fd = os.open(name, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        except OSError as error:
            if error.errno in (errno.EACCES, errno.EPERM):
                raise Refused(f"no permission to open {name}") from error
            if error.errno == errno.EBUSY:
                raise Refused(f"{name} is in use by another program") from error
            raise Lost(f"{name}: {error.strerror}") from error
        try:
            fcntl.ioctl(self.fd, termios.TIOCEXCL)
            settings = termios.tcgetattr(self.fd)
            settings[0] = settings[1] = settings[3] = 0
            settings[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
            settings[4] = settings[5] = termios.B115200
            settings[6][termios.VMIN], settings[6][termios.VTIME] = 1, 0
            termios.tcsetattr(self.fd, termios.TCSANOW, settings)
            termios.tcflush(self.fd, termios.TCIOFLUSH)
        except (OSError, termios.error) as error:
            os.close(self.fd)
            raise Lost(f"{name} is not a working serial port") from error

    def close(self):
        with contextlib.suppress(OSError):
            fcntl.ioctl(self.fd, termios.TIOCNXCL)
        with contextlib.suppress(OSError):
            os.close(self.fd)

    def wait(self, writing, timeout):
        try:
            return select.select([self.fd], [self.fd] if writing else [], [], max(timeout, 0))[:2]
        except (OSError, ValueError) as error:
            raise Lost(f"{self.name} is gone") from error

    def take(self):
        try:
            data = os.read(self.fd, 65536)
        except BlockingIOError:
            return
        except OSError as error:
            raise Lost(f"{self.name} is gone") from error
        if not data:
            raise Lost(f"{self.name} is gone")
        self.taken += len(data)
        *whole, self.tail = (self.tail + data).split(b"\n")
        self.lines.extend(whole)
        if len(self.tail) > MIB:
            raise Noise("a line without an end")

    def send(self, data, timeout=None):
        timeout = timeout or REPLY_WAIT
        view, deadline = memoryview(data), time.monotonic() + timeout
        most = self.taken + len(data) + MIB
        while view:
            readable, writable = self.wait(True, timeout)
            if not writable and (not readable or time.monotonic() > deadline):
                raise Noise("the Echo takes no more data")
            if readable:
                self.take()
                if self.taken > most:
                    raise Noise("the Echo sends without being asked")
            if writable:
                try:
                    view = view[os.write(self.fd, view[:4096]):]
                    deadline = time.monotonic() + timeout
                except BlockingIOError:
                    continue
                except OSError as error:
                    raise Lost(f"{self.name} is gone") from error

    def next(self, deadline):
        while not self.lines:
            left = deadline - time.monotonic()
            if left <= 0:
                raise Noise("no answer in time")
            if self.wait(False, left)[0]:
                self.take()
        return self.lines.popleft().rstrip(b"\r").decode("latin-1")

    def drain(self, timeout=None):
        deadline = time.monotonic() + (timeout or REPLY_WAIT)
        while self.wait(False, 0)[0]:
            self.take()
            self.lines.clear()
            if time.monotonic() > deadline:
                raise Noise("the Echo does not stop sending")
        self.lines.clear()
        self.tail = b""


class Echo:
    def __init__(self, port=None):
        self.port, self.line, self.repeats, self.moved, self.used = port, None, 0, 0, None

    def find(self):
        if self.port:
            return self.port if os.path.exists(self.port) else None
        found = usb_ports()
        if len(found) > 1:
            raise Refused(f"several serial ports could be the flasher, choose one with --port: {' '.join(found)}")
        return found[0] if found else None

    def connect(self):
        self.close()
        name = self.find()
        if not name:
            raise Lost(f"{self.port} does not exist" if self.port else "no serial port of the flasher found")
        self.line = Line(name)
        if name != self.used:
            print(f"using the serial port {name}", file=sys.stderr, flush=True)
            self.used = name
        try:
            self.synchronize()
            self.bootstrap()
        except BaseException:
            self.close()
            raise

    def close(self):
        if self.line:
            self.line.close()
            self.line = None

    def abort(self):
        if self.line:
            with contextlib.suppress(Lost, Noise, Refused):
                self.line.send(b"\x03\n", ABORT_WAIT)
                time.sleep(0.1)
                self.line.send(b"busybox stty sane\n", ABORT_WAIT)
                self.line.drain(ABORT_WAIT)

    def lasting(self, work):
        losses, before = 0, self.moved
        first = True
        while True:
            try:
                if not self.line:
                    self.connect()
                first = False
                return work()
            except Lost as error:
                self.close()
                if first:
                    raise Refused(str(error)) from error
                losses = 1 if self.moved > before else losses + 1
                before = self.moved
                if losses > RETRIES:
                    raise Refused(f"{error}, reconnecting did not help") from error
                print(f"\n{printable(error)}, waiting up to {RECONNECT_WAIT} s for it", file=sys.stderr, flush=True)
                self.reconnect(error)

    def reconnect(self, reason):
        deadline = time.monotonic() + RECONNECT_WAIT
        while True:
            try:
                self.connect()
                return
            except (Lost, Refused) as error:
                if time.monotonic() > deadline:
                    raise Refused(f"{reason}; {error}; connect it and run the same command again") from error
                time.sleep(0.5)

    def synchronize(self):
        for _ in range(RETRIES):
            mark = secrets.token_hex(4)
            with contextlib.suppress(Noise):
                self.line.send(b"\x03\n")
                time.sleep(0.1)
                self.line.drain()
                self.line.send(f"echo OD1B''{mark}\n".encode())
                deadline = time.monotonic() + SYNC_WAIT
                while not self.line.next(deadline).endswith(f"OD1B{mark}"):
                    pass
                return
        raise Refused(f"no shell answers on {self.line.name}")

    def retry(self, work):
        problem = None
        for turn in range(RETRIES + 1):
            if turn:
                self.repeats += 1
                self.synchronize()
            try:
                return work()
            except Noise as error:
                problem = error
            except (ValueError, IndexError):
                problem = "a damaged answer"
        raise Refused(f"{problem}, {RETRIES} repeats did not help")

    def type(self, text):
        data = text.encode("ascii") + b"\n"
        if len(data) > LINE_LIMIT:
            raise Refused(f"a command of {len(data)} bytes is too long for the serial line, use a shorter name")
        self.line.send(data)

    def shell(self, command, timeout=REPLY_WAIT):
        if "'" in command or "\n" in command:
            raise ValueError("a quote in a command")

        def work():
            mark = secrets.token_hex(4)
            self.type(f"c='{command}';if [ \"$(printf %s \"$c\"|busybox sha256sum|busybox cut -c1-8)\" = {sha256(command.encode())[:8]} ];"
                      f"then r=$(eval \"$c\");echo OD1C''{mark}.$?.$r.;else echo OD1C''{mark}.sum..;fi")
            deadline = time.monotonic() + timeout
            while True:
                _, found, rest = self.line.next(deadline).partition(f"OD1C{mark}.")
                if found:
                    code, answer = rest.split(".", 1)
                    if code == "sum" or not answer.endswith("."):
                        raise Noise("a damaged command")
                    return int(code), answer[:-1]
        return self.retry(work)

    def bootstrap(self):
        helper = HELPER.read_bytes()
        self.shell("busybox stty sane -echo;busybox stty echo")
        if self.helper_hash() == sha256(helper):
            return
        text = base64.b64encode(helper).decode()
        self.must(f"umask 077;busybox mkdir -p {OD1}")

        def work():
            self.must(f": >{OD1}/od1.b64")
            for start in range(0, len(text), 256):
                self.must(f"printf %s {text[start:start + 256]} >>{OD1}/od1.b64")
            self.must(f"busybox base64 -d <{OD1}/od1.b64 >{OD1}/od1.sh;busybox rm {OD1}/od1.b64")
            if self.helper_hash() != sha256(helper):
                raise Noise("the helper arrived damaged")
        self.retry(work)

    def helper_hash(self):
        return self.shell(f"busybox sha256sum 2>&- <{OD1}/od1.sh|busybox cut -c1-64")[1]

    def must(self, command, reason=None):
        code, answer = self.shell(command)
        if code:
            raise Refused(reason or f"the Echo could not run: {command}")
        return answer

    def start(self, *words):
        command, nonce = " ".join(str(word) for word in words), secrets.token_hex(4)
        self.type(f"sh {OD1}/od1.sh {nonce} {sha256(command.encode())[:8]} {command}")
        return nonce

    def answer(self, nonce, timeout):
        deadline = time.monotonic() + timeout
        while True:
            text = self.line.next(deadline)
            _, found, rest = text.partition(f"OD1 {nonce} ")
            if not found:
                if text.startswith("OD1 "):
                    raise Noise("a damaged answer")
                continue
            word, *rest = rest.split(" ")
            if word == "ERR":
                if rest[0] in REPEATED:
                    raise Noise(f"the Echo reports {' '.join(rest)}")
                raise Refused(f"the Echo refuses: {' '.join(rest)}", rest[0])
            return word, rest

    def call(self, *words, timeout=REPLY_WAIT):
        def work():
            nonce, lines = self.start(*words), []
            while True:
                word, rest = self.answer(nonce, timeout)
                if word == "OK":
                    return rest, lines
                if len(lines) == INFO_LINES:
                    raise Noise("more data than expected")
                lines.append((word, rest))
        return self.retry(work)

    def hello(self):
        def read():
            state = dict(item.split("=", 1) for item in self.call("hello")[0])
            if (not {"boot", "mem", "flash", "attached", "rolling", "job"} <= set(state) or not re.fullmatch("[0-9]{1,12}", state["mem"])
                    or state["attached"] not in ("0", "1") or not SHA.fullmatch(state["flash"])):
                raise Noise("a damaged answer")
            return state

        def work():
            first, second = read(), read()
            if {**first, "mem": ""} != {**second, "mem": ""}:
                raise Noise("a damaged answer")
            return second
        return self.retry(work)

    def partitions(self):
        def read():
            found = []
            for word, rest in self.call("mtd")[1]:
                index, size, erase, write, oob, _, name = rest
                if word != "MTD":
                    raise Noise("a damaged answer")
                found.append({"mtd": int(index), "name": name, "size": int(size), "erase": int(erase), "write": int(write), "oob": int(oob)})
            return sorted(found, key=lambda entry: entry["mtd"])

        def work():
            found = read()
            if found != read() or [entry["mtd"] for entry in found] != list(range(PARTITIONS)):
                raise Noise(f"the Echo did not name its {PARTITIONS} partitions")
            return found
        found = self.retry(work)
        for entry in found:
            geometry = [entry[name] for name in ("size", "erase", "write", "oob")]
            if min(geometry) <= 0 or max(geometry) >= GEOMETRY_LIMIT or entry["size"] % entry["erase"]:
                raise Refused(f"mtd{entry['mtd']} has a geometry that this program does not know")
        return found

    def stat(self, name, limit=None):
        def work():
            nonce = self.start("stat", name, *(() if limit is None else (limit,)))
            size, digest = self.answer(nonce, HASH_WAIT)[1]
            if not SHA.fullmatch(digest):
                raise Noise("a damaged answer")
            return int(size), digest
        try:
            return self.retry(work)
        except Refused as error:
            if error.code in ("E_NOFILE", "E_SIZE"):
                return None
            raise

    def put(self, name, offset, data):
        text = base64.b64encode(data)
        lines = b"".join(b":" + text[at:at + LINE_DATA] + b"\n" for at in range(0, len(text), LINE_DATA)) + b".\n"

        def work():
            nonce = self.start("put", name, offset, len(data), sha256(data))
            try:
                if self.answer(nonce, REPLY_WAIT)[0] != "READY":
                    raise Noise("a damaged answer")
                self.line.send(lines)
                word, rest = self.answer(nonce, HASH_WAIT)
            except Refused as error:
                if error.code == "E_OFFSET" and str(error).endswith(f" {offset + len(data)}"):
                    return
                raise
            if word != "OK" or int(rest[0]) != offset + len(data):
                raise Noise("a damaged answer")
        self.retry(work)
        self.moved += len(data)

    def get(self, name, offset, length):
        def work():
            nonce = self.start("get", name, offset, length)
            word, rest = self.answer(nonce, HASH_WAIT)
            if word != "DATA" or int(rest[0]) != length:
                raise Noise("a damaged answer")
            body, size = [], 0
            while True:
                text = self.line.next(time.monotonic() + REPLY_WAIT)
                if text.startswith("OD1 "):
                    if text != f"OD1 {nonce} OK":
                        raise Noise("a damaged answer")
                    break
                body.append(text)
                size += len(text) + 1
                if size > 2 * length + 4096:
                    raise Noise("more data than expected")
            data = base64.b64decode("".join(body), validate=True)
            if len(data) != length or sha256(data) != rest[1]:
                raise Noise("a damaged block")
            return data
        data = self.retry(work)
        self.moved += len(data)
        return data

    def remove(self, name):
        self.call("rm", name)

    def nand(self, entry, offset, length):
        def work():
            nonce, ecc = self.start("nand", entry["mtd"], offset, length), []
            word, rest = self.answer(nonce, HASH_WAIT)
            while word == "ECC":
                if len(ecc) >= length // entry["write"]:
                    raise Noise("more data than expected")
                ecc.append(rest[0])
                word, rest = self.answer(nonce, HASH_WAIT)
            size, digest = rest
            errors = sha256("".join(f"{ECC_TEXT}{text}\n" for text in ecc).encode())
            if word != "OK" or int(size) != raw_size(entry, length) or self.nand_hashes() != f"{errors} {digest}":
                raise Noise("a damaged answer")
            return digest, sorted(int(text, 16) for text in ecc)
        return self.retry(work)

    def nand_hashes(self):
        return self.shell(f'cd {OD1};busybox grep -o "{ECC_TEXT}0x[0-9a-fA-F]*" nand.log|busybox sha256sum|busybox cut -c1-64;'
                          "busybox sha256sum <files/chunk|busybox cut -c1-64", HASH_WAIT)[1]

    def whole_partition(self, entry):
        code, digest = self.shell(
            f'nanddump --bb=padbad --oob -s 0 -l {entry["size"]} "$OD1_ROOT"/dev/mtd{entry["mtd"]} </dev/null 2>{OD1}/whole.log'
            "|busybox sha256sum|busybox cut -c1-64", NAND_WAIT)
        if code or not SHA.fullmatch(digest):
            raise Refused(f"the Echo could not hash mtd{entry['mtd']}")
        return digest

    def file_hash(self, path):
        digest = self.shell(f'p="$OD1_ROOT"{path};[ -f "$p" ]&&busybox sha256sum <"$p"|busybox cut -c1-64', HASH_WAIT)[1]
        return digest if SHA.fullmatch(digest) else None


def raw_size(entry, length):
    return length + length // entry["write"] * entry["oob"]


def remote_name(text):
    if not NAME.fullmatch(text) or len(text) > 100:
        raise Refused(f"{text!r} is not a usable name: up to 100 letters, digits and ._+-, no part may start with a dot")
    return text


def plain_file(path):
    mode = path.lstat().st_mode
    if not stat.S_ISREG(mode):
        raise Refused(f"{path} is not a regular file")
    if not path.stat().st_size:
        raise Refused(f"{path} is empty")
    return path


def stat_of(echo, name):
    found = echo.stat(name)
    if not found:
        raise Refused(f"the Echo no longer has {name}")
    return found


def put_file(echo, source, name):
    size, digest = hash_file(source)
    target = f"{KIT}/{name}"
    if echo.file_hash(target) == digest:
        print(f"VERIFIED {target} {size} bytes {digest}, was already there")
        return
    part = f"up/{digest[:32]}"
    echo.must(f'for f in {OD1}/files/up/*;do [ "${{f##*/}}" = {digest[:32]} ]||busybox rm -f "$f";done')
    have = echo.stat(part)
    offset = have[0] if have and have[0] <= size and hash_file(source, have[0])[1] == have[1] else 0
    if have and not offset:
        echo.remove(part)
    free = int(echo.hello()["mem"]) * 1024
    if free < size - offset + TARGET_SPARE:
        raise Refused(f"the Echo has {free // MIB} MiB of free RAM, too little for {source}")
    if offset:
        print(f"{name}: continuing at {offset} of {size} bytes", file=sys.stderr)
    with open(source, "rb") as file, Progress(name, size, offset) as progress:
        file.seek(offset)
        while offset < size:
            data = file.read(min(PUT, size - offset))
            if not data:
                break
            echo.put(part, offset, data)
            offset += len(data)
            progress.add(len(data))
    if echo.stat(part) != (size, digest):
        echo.remove(part)
        raise Refused(f"the SHA-256 of {name} on the Echo differs from {source}, nothing was kept; did the file change?")
    echo.shell(f'p="$OD1_ROOT"{target};umask 077;busybox mkdir -p "${{p%/*}}"&&[ ! -d "$p" ]&&busybox mv {OD1}/files/{part} "$p"')
    if echo.file_hash(target) != digest:
        raise Refused(f"{target} could not be put in place")
    print(f"VERIFIED {target} {size} bytes {digest}")


def remote_list(echo, path):
    echo.must(f'cd "$OD1_ROOT"{path}&&busybox mkdir -p {OD1}/files&&busybox find . ! -type d|busybox sort >{OD1}/files/list',
              f"{path} is not a folder on the Echo")
    size, digest = stat_of(echo, "list")
    if size > LIST_LIMIT:
        raise Refused(f"the list of {path} has {size} bytes, more than {LIST_LIMIT}")
    data = fetch(echo, "list", size)
    if sha256(data) != digest:
        raise Refused(f"the list of {path} changed while it was read")
    echo.remove("list")
    return [text[2:] for text in data.decode("utf-8", "replace").splitlines()]


def fetch(echo, name, size):
    return b"".join(echo.get(name, at, min(GET, size - at)) for at in range(0, size, GET))


def put(echo, source, name):
    source = Path(source)
    if not source.exists():
        raise Refused(f"{source} does not exist")
    name = remote_name(name or source.resolve().name)
    if not source.is_dir():
        echo.lasting(lambda: put_file(echo, plain_file(source), name))
        return
    files = {}
    for path in sorted(source.rglob("*")):
        if path.is_symlink() or not path.is_dir():
            files[remote_name(f"{name}/{path.relative_to(source).as_posix()}")] = plain_file(path)
    if not files:
        raise Refused(f"{source} holds no files")

    def work():
        for target, path in files.items():
            put_file(echo, path, target)
        extra = sorted({f"{name}/{found}" for found in remote_list(echo, f"{KIT}/{name}")} - set(files))
        if extra:
            raise Refused(f"{KIT}/{name} on the Echo also holds other files: {' '.join(extra)}")
        print(f"VERIFIED {KIT}/{name} holds exactly these {len(files)} files")
    echo.lasting(work)


def get_file(echo, source, target):
    echo.must(f'p="$OD1_ROOT"{source};[ -f "$p" ]&&busybox mkdir -p {OD1}/files&&busybox ln -sfn "$p" {OD1}/files/out',
              f"{source} is not a regular file on the Echo")
    size, digest = stat_of(echo, "out")
    if target.exists():
        if target.is_file() and hash_file(target) == (size, digest):
            print(f"VERIFIED {target} {size} bytes {digest}, was already there")
            return
        raise Refused(f"{target} already exists and differs")
    part = part_of(target)
    with contextlib.suppress(FileExistsError):
        os.close(os.open(part, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
    plain = part.lstat()
    if not stat.S_ISREG(plain.st_mode) or plain.st_nlink != 1:
        raise Refused(f"{part} is not a regular file")
    done, local = hash_file(part)
    if done and (done > size or echo.stat("out", done) != (size, local)):
        done = 0
    need_space(target.parent, size - done)
    if done:
        print(f"{target.name}: continuing at {done} of {size} bytes", file=sys.stderr)
    with open(part, "r+b") as file, Progress(target.name, size, done) as progress:
        file.truncate(done)
        file.seek(done)
        while done < size:
            data = echo.get("out", done, min(GET, size - done))
            file.write(data)
            file.flush()
            done += len(data)
            progress.add(len(data))
        os.fsync(file.fileno())
    if echo.stat("out") != (size, digest) or hash_file(part) != (size, digest):
        part.unlink()
        raise Refused(f"the SHA-256 of {target.name} differs from {source}, nothing was kept; did the file change?")
    os.replace(part, target)
    sync_folder(target.parent)
    echo.remove("out")
    print(f"VERIFIED {target} {size} bytes {digest}")


def get(echo, source, target):
    if not source.startswith("/"):
        source = f"{KIT}/{source}"
    source = f"/{remote_name(source.strip('/'))}"
    target = Path(target or source.rsplit("/", 1)[1]).absolute()
    private_target(target)

    def work():
        if echo.shell(f'[ -d "$OD1_ROOT"{source} ]')[0]:
            target.parent.mkdir(parents=True, exist_ok=True)
            get_file(echo, source, target)
            return
        for link in links_below(target):
            outside_git(real(link))
        names = [remote_name(name) for name in remote_list(echo, source)]
        if not names:
            raise Refused(f"{source} holds no files")
        for name in names:
            private_target(target / name)
        target.mkdir(mode=0o700, parents=True, exist_ok=True)
        for name in names:
            (target / name).parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            get_file(echo, f"{source}/{name}", target / name)
    echo.lasting(work)


class Dump:
    def __init__(self, folder, entries):
        self.folder, self.file = folder, folder / "manifest.json"
        fresh = {"version": 1, "piece": PIECE, "partitions": entries, "pieces": {str(entry["mtd"]): [] for entry in entries}}
        self.state = fresh
        if self.file.exists():
            try:
                self.state = json.loads(self.file.read_text(encoding="ascii"))
                same = all(self.state[key] == fresh[key] for key in ("version", "piece", "partitions"))
                for pieces in self.state["pieces"].values():
                    for piece in pieces:
                        if not SHA.fullmatch(piece["sha256"]) or not isinstance(piece["ecc"], list):
                            raise ValueError("piece")
            except (ValueError, KeyError, TypeError) as error:
                raise Refused(f"{self.file} is damaged, use a new folder") from error
            if not same or set(self.state["pieces"]) != set(fresh["pieces"]):
                raise Refused(f"{folder} holds a dump of other partitions, use a new folder")
        elif any(folder.iterdir()):
            raise Refused(f"{folder} is not empty and holds no dump to continue")
        self.entries = entries
        self.unstable = {}
        self.earlier = set()

    def save(self):
        write_whole(self.file, json.dumps(self.state, indent=1) + "\n")

    def pieces(self, entry):
        return self.state["pieces"][str(entry["mtd"])]

    def final(self, entry):
        return self.folder / f"mtd{entry['mtd']}.bin"

    def part(self, entry):
        return self.folder / f"mtd{entry['mtd']}.bin.part"

    def recover(self, entry):
        pieces = self.pieces(entry)
        del pieces[self.count(entry):]
        good = recover_part(self.part(entry), self.final(entry), [piece["sha256"] for piece in pieces],
                            lambda index: raw_size(entry, self.length(entry, index)))
        del pieces[good:]
        self.earlier |= {(entry["mtd"], index) for index in range(good)}

    def length(self, entry, index):
        return min(PIECE, entry["size"] - index * PIECE)

    def count(self, entry):
        return (entry["size"] + PIECE - 1) // PIECE

    def read(self, echo, entry, index, progress=None):
        digest, ecc = echo.nand(entry, index * PIECE, self.length(entry, index))
        size, body = raw_size(entry, self.length(entry, index)), []
        for at in range(0, size, GET):
            body.append(echo.get("chunk", at, min(GET, size - at)))
            if progress:
                progress.add(len(body[-1]))
        data = b"".join(body)
        if sha256(data) != digest:
            raise Refused(f"mtd{entry['mtd']} piece {index} changed in the RAM of the Echo")
        write_at(self.part(entry), index * raw_size(entry, PIECE), data)
        self.pieces(entry)[index:index + 1] = [{"sha256": digest, "ecc": ecc}]
        self.earlier.discard((entry["mtd"], index))
        self.save()

    def fetch(self, echo):
        total = sum(raw_size(entry, entry["size"]) for entry in self.entries)
        self.save()
        for entry in self.entries:
            self.recover(entry)
        for entry in self.entries:
            self.probe(echo, entry)
        done = sum(self.part(entry).stat().st_size for entry in self.entries)
        need_space(self.folder, total - done)
        if done:
            print(f"continuing at {done} of {total} bytes", file=sys.stderr)
        with Progress("dump", total, done) as progress:
            for entry in self.entries:
                for index in range(len(self.pieces(entry)), self.count(entry)):
                    self.read(echo, entry, index, progress)

    def refuse_other(self, entry):
        raise Refused(f"mtd{entry['mtd']} is not what an earlier run saved in {self.folder}: another Echo, its NAND was written since, "
                      "or it reads differently each time; the earlier pieces were kept, use a new folder")

    def probe(self, echo, entry):
        for index, piece in enumerate(self.pieces(entry)):
            if not piece["ecc"]:
                if echo.nand(entry, index * PIECE, self.length(entry, index))[0] != piece["sha256"]:
                    self.refuse_other(entry)
                return

    def repair(self, echo, entry):
        pieces = self.pieces(entry)
        changed = [index for index, piece in enumerate(pieces)
                   if echo.nand(entry, index * PIECE, self.length(entry, index))[0] != piece["sha256"]]
        if any((entry["mtd"], index) in self.earlier and not pieces[index]["ecc"] for index in changed):
            self.refuse_other(entry)
        for index in changed:
            self.read(echo, entry, index)
        return changed

    def compare(self, echo, entry):
        name, changed = f"mtd{entry['mtd']}.bin", []
        for _ in range(3):
            print(f"{name}: the Echo reads and hashes the whole partition again", file=sys.stderr, flush=True)
            size, digest = hash_file(self.part(entry))
            if size == raw_size(entry, entry["size"]) and echo.whole_partition(entry) == digest:
                return digest
            print(f"{name}: differs, comparing piece by piece", file=sys.stderr, flush=True)
            changed = self.repair(echo, entry)
        if not changed or not all(self.pieces(entry)[index]["ecc"] for index in changed):
            raise Refused(f"{name} reads differently every time, the dump is not finished")
        self.unstable[name] = [index * PIECE for index in changed]
        return hash_file(self.part(entry))[1]

    def finish(self, sums):
        for entry in self.entries:
            self.part(entry).rename(self.final(entry))
        lines = {name: f"{digest}  {name}\n" for name, digest in sums.items()}
        report = self.folder / "UNSTABLE"
        if self.unstable:
            write_whole(report, "".join(lines[name] for name in self.unstable))
        else:
            report.unlink(missing_ok=True)
        write_whole(self.folder / "SHA256SUMS", "".join(line for name, line in lines.items() if name not in self.unstable))


def detached(echo):
    state = echo.hello()
    if state["attached"] != "0":
        raise Refused("UBI is attached on the Echo, which may move or erase blocks; restart the flasher and dump before the first attach")
    if state["job"] != "none":
        raise Refused("opendot-flash is running or its result was not collected")
    return state["boot"]


def dump(echo, folder, chosen):
    folder = Path(folder).absolute()
    outside_git(real(folder))
    if any(links_below(folder)):
        raise Refused(f"{folder} holds a symbolic link, use a new folder")
    if (folder / "SHA256SUMS").exists():
        raise Refused(f"{folder} already holds a finished dump")

    def work():
        boot = detached(echo)
        entries = [entry for entry in echo.partitions() if not chosen or entry["mtd"] in chosen]
        missing = sorted(set(chosen or ()) - {entry["mtd"] for entry in entries})
        if missing or not entries:
            raise Refused(f"the Echo has no {' '.join(f'mtd{index}' for index in missing) or 'MTD partitions'}")
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        state = Dump(folder, entries)
        state.fetch(echo)
        sums = {f"mtd{entry['mtd']}.bin": state.compare(echo, entry) for entry in entries}
        if detached(echo) != boot:
            raise Lost("the Echo restarted during the comparison")
        echo.remove("chunk")
        state.finish(sums)
        return state, sums

    state, sums = echo.lasting(work)
    for entry in state.entries:
        name = f"mtd{entry['mtd']}.bin"
        print(f"{'UNSTABLE' if name in state.unstable else 'VERIFIED'} {folder / name} {raw_size(entry, entry['size'])} bytes {sums[name]}")
        damaged = [offset for piece in state.pieces(entry) for offset in piece["ecc"]]
        if damaged:
            print(f"WARNING mtd{entry['mtd']}: uncorrectable bit errors at {' '.join(f'0x{offset:x}' for offset in damaged)}")
    for name, offsets in state.unstable.items():
        print(f"WARNING {name}: the pieces at {' '.join(f'0x{offset:x}' for offset in offsets)} have uncorrectable errors and read differently each time")
    return UNSTABLE if state.unstable else 0


def settled(echo, command, timeout=REPLY_WAIT):
    def work():
        first, second = echo.shell(command, timeout), echo.shell(command, timeout)
        if first != second:
            raise Noise("a damaged answer")
        return second
    return echo.retry(work)


def volume_size(name):
    return LAYOUT[name][1] * LEB


def check_volumes(echo, names):
    answer = settled(echo, 'cd "$OD1_ROOT"/sys/class/ubi&&for d in ubi0_*;do echo -n "${d#ubi0_}" '
                           '$(cd $d&&busybox cat name reserved_ebs usable_eb_size upd_marker corrupted),;done')[1]
    found = {}
    for text in answer.split(",")[:-1]:
        fields = text.split()
        if len(fields) != 6:
            raise Refused("the Echo does not describe its UBI volumes as expected")
        found.setdefault(fields[1], []).append([fields[0], *fields[2:]])
    for name in ("idme_nand", *names):
        index, blocks = LAYOUT[name]
        if len(found.get(name, ())) != 1:
            raise Refused(f"the Echo has {len(found.get(name, ()))} volumes named {name}, exactly one is expected")
        for what, have, want in zip(("the id", "reserved_ebs", "usable_eb_size", "upd_marker", "corrupted"),
                                    found[name][0], (index, blocks, LEB, 0, 0)):
            if have != str(want):
                raise Refused(f"{what} of {name} is {have}, not {want}")


def confirmed_unit(echo):
    code, answer = settled(
        echo, f'f="$OD1_ROOT"/run/opendot-flash/unit;v="$OD1_ROOT"/dev/ubi0_{LAYOUT["idme_nand"][0]};[ -f "$f" ]||exit 3;'
        f'[ "$(busybox wc -c <"$v")" -eq {volume_size("idme_nand")} ]||exit 4;u=$(busybox sha256sum <"$v"|busybox cut -c1-64);'
        f'[ "$u" = "$(busybox cat "$f")" ]||exit 5;printf "{UNIT_LABEL} %s" "$u"|busybox sha256sum|busybox cut -c1-64', HASH_WAIT)
    reasons = {3: "no unit is confirmed, run on the Echo: opendot-flash attach UNIT_SHA256",
               4: "idme_nand cannot be read in full",
               5: "this is not the unit that was confirmed at attach"}
    if code in reasons:
        raise Refused(reasons[code])
    if code or not SHA.fullmatch(answer):
        raise Refused("the Echo could not check which unit it is")
    return answer


def savable(echo, names):
    state = echo.hello()
    if state["attached"] != "1":
        raise Refused("UBI is not attached on the Echo, run on it: opendot-flash attach UNIT_SHA256")
    if state["job"] != "none":
        raise Refused("opendot-flash is running or its result was not collected")
    check_volumes(echo, names)
    return state["boot"], confirmed_unit(echo)


def save_folder(path):
    folder = real(path)
    outside_git(folder)
    if not folder.exists():
        return folder
    if not folder.is_dir():
        raise Refused(f"{folder} is not a folder")
    found = {entry.name: entry.lstat() for entry in folder.iterdir()}
    if "SHA256SUMS" in found:
        raise Refused(f"{folder} already holds a finished save")
    known = {"save.json", "save.json.new", "SHA256SUMS.new", "unit", "unit.new",
             *(f"{name}.bin{end}" for name in SAVED for end in ("", ".part"))}
    if found and ("save.json" not in found or not set(found) <= known
                  or any(not stat.S_ISREG(entry.st_mode) or entry.st_nlink != 1 for entry in found.values())):
        raise Refused(f"{folder} is not empty and holds no unfinished save")
    return folder


class Save:
    def __init__(self, folder, names, unit, boot):
        self.folder, self.file, self.names = folder, folder / "save.json", names
        fresh = {"version": 1, "unit": unit, "boot": boot, "leb": LEB, "lebs": SAVE_LEBS, "volumes": names}
        self.state = {**fresh, "pieces": {name: [] for name in names}}
        if not self.file.exists():
            return
        try:
            self.state = json.loads(self.file.read_text(encoding="ascii"))
            differs = [key for key in fresh if self.state[key] != fresh[key]]
            digests = [digest for pieces in self.state["pieces"].values() for digest in pieces]
            if not all(SHA.fullmatch(digest) for digest in digests) or (not differs and set(self.state["pieces"]) != set(names)):
                raise ValueError("pieces")
        except (ValueError, KeyError, TypeError, AttributeError) as error:
            raise Refused(f"{self.file} is damaged, use a new folder") from error
        for key, reason in (("unit", "of another unit"), ("boot", "from an earlier start of the Echo, which cannot be mixed with this one"),
                            ("volumes", "of other volumes, name the same ones"), ("version", "of another format"),
                            ("leb", "of another format"), ("lebs", "of another format")):
            if key in differs:
                raise Refused(f"{folder} holds an unfinished save {reason}; or use a new folder")

    def write(self):
        write_whole(self.file, json.dumps(self.state, indent=1) + "\n")

    def part(self, name):
        return self.folder / f"{name}.bin.part"

    def final(self, name):
        return self.folder / f"{name}.bin"

    def count(self, name):
        return (LAYOUT[name][1] + SAVE_LEBS - 1) // SAVE_LEBS

    def length(self, name, index):
        return min(SAVE_LEBS, LAYOUT[name][1] - index * SAVE_LEBS) * LEB

    def held(self, name):
        for path in (self.part(name), self.final(name)):
            if path.exists():
                return min(path.stat().st_size, volume_size(name))
        return 0

    def recover(self, name):
        pieces = self.state["pieces"][name]
        del pieces[self.count(name):]
        del pieces[recover_part(self.part(name), self.final(name), pieces, lambda index: self.length(name, index)):]

    def read(self, echo, name, index):
        volume, size = LAYOUT[name][0], self.length(name, index)

        def work():
            code = echo.shell('cd "$OD1_ROOT"/run/od1&&busybox mkdir -p files&&busybox rm -f files/chunk&&'
                              f'busybox dd if="$OD1_ROOT"/dev/ubi0_{volume} of=files/chunk bs={LEB} '
                              f'skip={index * SAVE_LEBS} count={size // LEB} 2>/dev/null', HASH_WAIT)[0]
            if code:
                raise Refused(f"the Echo could not read {name}")
            have = echo.stat("chunk")
            if not have or have[0] != size:
                raise Noise(f"a piece of {name} has the wrong size")
            data = fetch(echo, "chunk", size)
            if sha256(data) != have[1]:
                raise Noise(f"a piece of {name} changed in the RAM of the Echo")
            return data
        data = echo.retry(work)
        write_at(self.part(name), index * SAVE_LEBS * LEB, data)
        self.state["pieces"][name].append(sha256(data))
        self.write()

    def compare(self, echo, name):
        size, digest = hash_file(self.part(name))
        for _ in range(2):
            if size == volume_size(name) and volume_hash(echo, name) == digest:
                return digest
        raise Refused(f"{name} on the Echo does not read the same as what was saved, was it written during the save? "
                      "the save is not finished, use a new folder")

    def finish(self, sums):
        for name in self.names:
            self.part(name).rename(self.final(name))
        unit = f"{self.state['unit']}\n"
        write_whole(self.folder / "unit", unit)
        lines = [f"{sums[name]}  {name}.bin\n" for name in self.names] + [f"{sha256(unit.encode('ascii'))}  unit\n"]
        write_whole(self.folder / "SHA256SUMS", "".join(lines))


def volume_hash(echo, name):
    digest = echo.shell(f'busybox sha256sum <"$OD1_ROOT"/dev/ubi0_{LAYOUT[name][0]}|busybox cut -c1-64', NAND_WAIT)[1]
    return digest if SHA.fullmatch(digest) else None


def drop_chunk(echo):
    if echo.line:
        with contextlib.suppress(Lost, Noise, Refused, OSError):
            echo.synchronize()
            echo.remove("chunk")


def save(echo, folder, chosen):
    unknown = sorted(set(chosen) - set(SAVED))
    if unknown:
        raise Refused(f"save knows the volumes {' '.join(SAVED)}, not {' '.join(unknown)}")
    names = [name for name in SAVED if not chosen or name in chosen]
    folder = save_folder(folder)

    def work():
        boot, unit = savable(echo, names)
        state = Save(folder, names, unit, boot)
        total = sum(volume_size(name) for name in names)
        need_space(next(path for path in (folder, *folder.parents) if path.exists()), total - sum(state.held(name) for name in names))
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        folder.chmod(0o700)
        state.write()
        for name in names:
            state.recover(name)
        done = sum(state.held(name) for name in names)
        if done:
            print(f"continuing at {done} of {total} bytes", file=sys.stderr)
        sums = {}
        with Progress("save", total, done) as progress:
            for name in names:
                for index in range(len(state.state["pieces"][name]), state.count(name)):
                    state.read(echo, name, index)
                    progress.add(state.length(name, index))
                sums[name] = state.compare(echo, name)
        if savable(echo, names) != (boot, unit):
            raise Refused("the Echo restarted during the save")
        echo.remove("chunk")
        state.finish(sums)
        return sums

    try:
        sums = echo.lasting(work)
    except BaseException:
        drop_chunk(echo)
        raise
    for name in names:
        print(f"VERIFIED {name} {volume_size(name)} {sums[name]}")


def check(echo):
    def work():
        state = echo.hello()
        known = state["flash"] == sha256(FLASH_TOOL.read_bytes())
        print(f"flasher on {echo.line.name}, {int(state['mem']) // 1024} MiB of RAM free, "
              f"UBI {'attached' if state['attached'] != '0' else 'detached'}, opendot-flash {'is' if known else 'is NOT'} the one of this checkout")
        for entry in echo.partitions():
            print(f"mtd{entry['mtd']} {printable(entry['name'])}: {entry['size']} bytes, {raw_size(entry, entry['size'])} with OOB")
        data, times = os.urandom(MIB), []
        echo.remove("up/check")
        began = time.monotonic()
        for at in range(0, len(data), PUT):
            echo.put("up/check", at, data[at:at + PUT])
        times.append(time.monotonic() - began)
        began = time.monotonic()
        same = fetch(echo, "up/check", len(data)) == data
        times.append(time.monotonic() - began)
        echo.remove("up/check")
        if not same:
            raise Refused("the test data came back changed")
        print(f"VERIFIED 1 MiB of random data both ways, {1 / times[0]:.2f} MiB/s to the Echo, {1 / times[1]:.2f} MiB/s from it")
    echo.lasting(work)


def main(arguments=None):
    parser = argparse.ArgumentParser(description="Moves files between this computer and the RAM of the OpenDot USB flasher.")
    parser.add_argument("--port", help="serial port, found by its USB ids when left out")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("check", help="test the connection, writes only to the RAM of the Echo")
    command = commands.add_parser("put", help=f"send a file or a folder to {KIT} on the Echo")
    command.add_argument("source")
    command.add_argument("name", nargs="?", help=f"name under {KIT}, the name of the source when left out")
    command = commands.add_parser("get", help="fetch a file or a folder from the Echo")
    command.add_argument("source", help=f"absolute path, or a name under {KIT}")
    command.add_argument("target", nargs="?")
    command = commands.add_parser("dump", help="fetch the raw NAND with OOB")
    command.add_argument("folder")
    command.add_argument("--mtd", type=int, action="append", help="only this partition, may be repeated")
    command = commands.add_parser("save", help="fetch the UBI volumes that a rollback takes back, after opendot-flash attach")
    command.add_argument("folder")
    command.add_argument("volume", nargs="*", help=f"of {' '.join(SAVED)}, all of them when left out")
    options = parser.parse_args(arguments)
    if sys.platform not in ("linux", "darwin"):
        sys.exit("transfer: FAILED: this program needs Linux or macOS")
    echo = Echo(options.port)
    status = 0
    os.umask(0o077)
    try:
        if options.command == "check":
            check(echo)
        elif options.command == "put":
            put(echo, options.source, options.name)
        elif options.command == "get":
            get(echo, options.source, options.target)
        elif options.command == "save":
            save(echo, options.folder, options.volume)
        else:
            status = dump(echo, options.folder, options.mtd)
    except (Refused, OSError) as error:
        echo.abort()
        sys.exit(f"transfer: FAILED: {printable(error)}")
    except KeyboardInterrupt:
        echo.abort()
        print("\ntransfer: stopped, the same command continues", file=sys.stderr)
        status = 130
    finally:
        echo.close()
    if echo.repeats:
        print(f"{echo.repeats} damaged blocks or answers were repeated", file=sys.stderr)
    sys.exit(status)


if __name__ == "__main__":
    main()

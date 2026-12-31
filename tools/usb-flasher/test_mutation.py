#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import base64
from collections import deque
import copy
import hashlib
from pathlib import Path
import random
import re
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import zlib

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE / "lab")]
import check_fit
import check_uboot
import make_record
import scan
import transfer
from make_fixtures import STAMP, UBOOT, access_files, container, digest, fdt, half, noise, packed, pairs, system, u32
from test_opendot_flash import Library, saved_list

SEED = 20261224
REFUSED = (OSError, ValueError, struct.error, subprocess.CalledProcessError)
EXTREMES = (0, 1, 3, 4, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFC, 0xFFFFFFFF)
VERSION = "anti-rollback-version"


def mutate(rng, data, spots=None):
    data = bytearray(data)
    for _ in range(rng.choice((1, 1, 1, 2, 4))):
        at = rng.choice(rng.choice(spots)) if spots else rng.randrange(len(data) or 1)
        other = rng.choice(rng.choice(spots)) if spots else rng.randrange(len(data) or 1)
        size = rng.choice((1, 4, 8, 64, 512))
        kind = rng.randrange(6)
        if kind == 0 and at < len(data):
            data[at] ^= 1 << rng.randrange(8)
        elif kind == 1:
            del data[at:at + size]
        elif kind == 2:
            data[at:at] = data[at:at + size]
        elif kind == 3:
            first, second = sorted((at, other))
            if first + size <= second:
                data[first:first + size], data[second:second + size] = data[second:second + size], data[first:first + size]
        elif kind == 4:
            data[at & ~3:(at & ~3) + 4] = u32(rng.choice((*EXTREMES, len(data) & 0xFFFFFFFF, at)))
        else:
            del data[at:]
    return bytes(data)


def parse(data):
    start, strings = struct.unpack_from(">II", data, 8)
    at, stack = start, [[]]
    while True:
        tag, = struct.unpack_from(">I", data, at)
        at += 4
        if tag == 1:
            end = data.index(b"\0", at)
            child = []
            stack[-1].append((data[at:end].decode("latin-1"), child))
            stack.append(child)
            at = (end + 4) & ~3
        elif tag == 2:
            stack.pop()
        elif tag == 3:
            length, offset = struct.unpack_from(">II", data, at)
            name = data[strings + offset:data.index(b"\0", strings + offset)].decode("latin-1")
            stack[-1].append((name, data[at + 8:at + 8 + length]))
            at = (at + 11 + length) & ~3
        elif tag == 9:
            return stack[0][0][1]
        elif tag != 4:
            raise ValueError(f"tag {tag}")


def walk(tree, path=""):
    yield path, tree
    for name, value in tree:
        if isinstance(value, list):
            yield from walk(value, f"{path}/{name}")


def child(tree, wanted):
    return next(value for name, value in tree
                if isinstance(value, list) and (name == wanted or name.startswith(wanted + "@")))


def reshape(rng, tree):
    content = rng.choice([content for _, content in walk(tree)])
    if not content:
        content.append((VERSION, u32(3)))
        return
    at = rng.randrange(len(content))
    name, value = content[at]
    kind = rng.randrange(6)
    if kind == 0:
        del content[at]
    elif kind == 1:
        content.insert(at, (name, copy.deepcopy(value)))
    elif kind == 2:
        content[at] = name + rng.choice(("@1", "@", "-2", "x")), value
    elif kind == 3:
        content[at] = name, mutate(rng, value) if isinstance(value, bytes) else []
    elif kind == 4:
        content.insert(at, (VERSION, u32(rng.choice((1, 2, 3)))))
    elif isinstance(value, list):
        content.insert(at, (name + "@1", copy.deepcopy(value)))
        for index, (key, old) in enumerate(value):
            if key == VERSION:
                value[index] = key, u32(3)
            elif key == "data":
                value[index] = key, old[:-1] + bytes([old[-1] ^ 1])


def spots(image):
    total = struct.unpack_from(">I", image, 4)[0]
    return [range(64), range(56, 320), range(max(0, total - 700), total), range(total - 4, total + 64),
            range(len(image) - 64, len(image))]


def cpio(files):
    entry = check_fit.RAM_FIT["entry"]
    return b"".join(entry(number, mode, name, data) for number, (name, mode, data) in enumerate(files, 1))


ARCHIVE = cpio([("init", 0o100755, b"#!/bin/sh\n"), ("usr", 0o40755, b""), ("usr/sbin", 0o40755, b""),
                ("usr/sbin/tool", 0o100755, b"#!/bin/sh\ntrue\n"), ("TRAILER!!!", 0, b"")])


def linux_reads(archive):
    found, at = {}, 0
    while True:
        header = archive[at:at + 110]
        if header[:6] != b"070701" or not re.fullmatch(rb"[0-9a-fA-F]{104}", header[6:]):
            raise AssertionError(f"Linux reads no header at {at}")
        field = struct.unpack(">13I", bytes.fromhex(header[6:].decode()))
        name = archive[at + 110:at + 110 + field[11]]
        if not name.endswith(b"\0") or name.count(0) != 1:
            raise AssertionError(f"Linux reads another name than {name}")
        start = (at + 110 + field[11] + 3) // 4 * 4
        at = (start + field[6] + 3) // 4 * 4
        if name == b"TRAILER!!!\0":
            return found
        found[name[:-1].decode("ascii").lstrip("/")] = field[1], archive[start:start + field[6]]


def small_elf(kinds=(1, 4)):
    head = bytearray(64)
    head[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HH", head, 16, 2, 183)
    struct.pack_into("<Q", head, 32, 64)
    struct.pack_into("<HH", head, 54, 56, len(kinds))
    return bytes(head) + b"".join(struct.pack("<I52x", kind) for kind in kinds)


def small_fit():
    data = noise("kernel", 600)
    kernel = [("description", b"fixture\0"), ("data", data), ("type", b"kernel\0"), ("arch", b"arm64\0"),
              ("os", b"linux\0"), ("compression", b"gzip\0"), ("load", u32(0x40200000)), ("entry", u32(0x40200000)),
              ("hash-1", [("value", hashlib.sha256(data).digest()), ("algo", b"sha256\0")])]
    return fdt([("images", [("kernel-1", kernel)])], 0)


SECRETS = (("a MAC address", ":".join(["0a"] * 6)), ("a private IPv4 address", "192.168" + ".1.2"),
           ("a device serial number", "G" + "0A1" * 5), ("a private key", "-----BEGIN " + "PRIVATE KEY-----"),
           ("a public SSH key", "ssh-ed25519 " + "AAAA" * 17), ("a token", "ghp_" + "a" * 36))
TOKENS = ("0", "1", "-1", "+8", "1_0", "4096", "18446744073709551615", "9" * 4000, "9" * 5000, "\xb2", "x", "", "=", "E_NOFILE")
SHA = "0" * 64
ENTRY = {"mtd": 7, "name": "ubi0", "size": 37 * 262144, "erase": 262144, "write": 4096, "oob": 256}
BLOCK = noise("block", 64)


def honest(nonce, words):
    def says(*texts):
        return [f"OD1 {nonce} {text}" for text in texts]

    command = words[0]
    if command == "hello":
        return says(f"OK boot=1f mem=400000 flash={SHA} attached=0 rolling=none job=none")
    if command == "mtd":
        return says(*(f"MTD {index} 524288 262144 4096 256 0x0 part{index}" for index in range(8)), "OK")
    if command == "stat":
        return says(f"OK 100 {SHA}")
    if command == "get":
        return [*says(f"DATA {len(BLOCK)} {hashlib.sha256(BLOCK).hexdigest()}"),
                base64.b64encode(BLOCK).decode(), *says("OK")]
    if command == "nand":
        return says("ECC 0x00000000", f"OK {transfer.raw_size(ENTRY, ENTRY['erase'])} {SHA}")
    return says("OK")


def save_answer(command):
    if command.startswith('cd "$OD1_ROOT"/sys/class/ubi'):
        return "".join(f"{index} {name} {blocks} {transfer.LEB} 0 0," for name, (index, blocks) in transfer.LAYOUT.items())
    return SHA


def garble(rng, lines):
    lines, endless = list(lines), None
    for _ in range(rng.choice((1, 1, 2))):
        if not lines:
            break
        at = rng.randrange(len(lines))
        line = lines[at]
        kind = rng.choice((0, 1, 2, 3, 4, 5, 5, 5, 6, 6, 7))
        if kind == 0 and line:
            place = rng.randrange(len(line))
            lines[at] = line[:place] + chr(ord(line[place]) ^ 1 << rng.randrange(8)) + line[place + 1:]
        elif kind == 1:
            lines[at] = line[:rng.randrange(len(line) + 1)]
        elif kind == 2:
            lines.insert(at, line)
        elif kind == 3:
            other = rng.randrange(len(lines))
            lines[at], lines[other] = lines[other], line
        elif kind == 4:
            del lines[at]
        elif kind == 5:
            words = line.split(" ")
            place = rng.randrange(min(2, len(words) - 1), len(words))
            value = words[place].partition("=")
            words[place] = f"{value[0]}={rng.choice(TOKENS)}" if value[1] else rng.choice(TOKENS)
            lines[at] = " ".join(words)
        elif kind == 6:
            prefix = " ".join(line.split(" ")[:2])
            code = rng.choice(("E_NOFILE", "E_SIZE", "E_OFFSET", "E_HASH", "E_LINE", "E_ARGS", ""))
            lines[at] = f"{prefix} ERR {code}".rstrip()
        else:
            del lines[at + 1:]
            endless = rng.choice((line, ""))
    return lines, endless


class FakeLine:
    name = "fake"

    def __init__(self, rng=None, reply=honest, log=None, stuck=False, shell=None):
        self.rng, self.reply, self.log, self.shell = rng, reply, log, shell
        self.seed = rng.getrandbits(32) if rng and stuck else None
        self.queue, self.endless, self.served, self.waited = deque(), None, 0, (None, 0)

    def answer(self, lines):
        rng = self.rng if self.seed is None else random.Random(self.seed)
        lines, self.endless = garble(rng, lines) if rng else (lines, None)
        self.queue.extend(lines)

    def send(self, data, timeout=None):
        text = data.decode("latin-1")
        if mark := re.match(r"echo OD1B''(\w+)", text):
            self.drain()
            self.queue.append(f"OD1B{mark[1]}")
        elif (mark := re.search(r"else echo OD1C''(\w+)\.sum", text)) and self.shell:
            command = re.match(r"c='([^']*)'", text)[1]
            self.answer([f"OD1C{mark[1]}.0.{self.shell(command)}."])
        elif mark:
            errors = hashlib.sha256((self.log or f"{transfer.ECC_TEXT}0x00000000\n").encode()).hexdigest()
            self.queue.append(f"OD1C{mark[1]}.0.{errors} {SHA}.")
        elif mark := re.match(r'sh "\$OD1_ROOT"/run/od1/od1\.sh (\w+) \w+ (.*)\n', text):
            self.answer(self.reply(mark[1], mark[2].split()))

    def next(self, deadline):
        self.served += 1
        if self.served > 100000:
            raise AssertionError("the call has no end")
        count = self.waited[1] + 1 if self.waited[0] == deadline else 1
        self.waited = deadline, count
        if self.queue and count <= 200:
            return self.queue.popleft()
        if self.endless is not None and count <= 200:
            return self.endless
        raise transfer.Noise("no answer in time")

    def drain(self, timeout=None):
        self.queue.clear()
        self.endless = None


class MutationTest(unittest.TestCase):
    def setUp(self):
        self.rng = random.Random(SEED)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "image"

    def refuses(self, allowed, call, *arguments):
        try:
            return True, call(*arguments)
        except allowed:
            return False, None

    def damaged(self, image, rounds):
        for turn in range(rounds):
            if turn % 2:
                yield mutate(self.rng, image, spots(image))
                continue
            tree = parse(image)
            for _ in range(self.rng.choice((1, 1, 2))):
                reshape(self.rng, tree)
            yield packed(fdt(tree, 0)) if len(image) == UBOOT else fdt(tree, 0)

    def keeps_promises(self, data):
        total = struct.unpack_from(">I", data, 4)[0]
        self.assertEqual(len(data), UBOOT)
        self.assertFalse(data[total:].strip(b"\0"))
        nodes = dict(walk(parse(data)))
        for path, content in nodes.items():
            for name, value in content:
                if name == VERSION:
                    self.assertEqual(value, u32(2), path)
            parent, _, name = path.rpartition("/")
            if parent.startswith("/images/") and name.startswith("hash"):
                fields = dict(content)
                kind = fields["algo"].rstrip(b"\0").decode()
                self.assertEqual(fields["value"], digest(kind, dict(nodes[parent])["data"]), path)
        configurations = [(name, value) for name, value in nodes["/configurations"] if isinstance(value, list)]
        self.assertIn("conf-1", [name for name, _ in configurations])
        for name, content in configurations:
            self.assertIn(VERSION, dict(content), name)

    def test_uboot_containers(self):
        seeds = (packed(container("good")), pairs()["pair-a"],
                 packed(container("three", (("conf-1", 2), ("conf-2", 2)), hashes=("sha256", "sha1", "crc32"))))
        for seed in seeds:
            accepted = 0
            for data in (seed, *self.damaged(seed, 120)):
                self.path.write_bytes(data)
                took, result = self.refuses(REFUSED, check_uboot.check, self.path)
                if not took:
                    continue
                accepted += 1
                self.keeps_promises(data)
                if result[1]:
                    loader = child(child(parse(data), "images"), "kernel-1")
                    loader = dict(loader)["data"]
                    at = loader.index(STAMP)
                    self.assertEqual(loader[at + 32:at + 64],
                                     hashlib.sha256(loader[:at + 32] + bytes(32) + loader[at + 64:]).digest())
            self.assertGreater(accepted, 0)

    def test_uboot_pairs(self):
        first, second = self.path, self.path.with_name("second")
        seeds = pairs()
        first.write_bytes(seeds["pair-a"])
        others = [seeds["pair-b"], seeds["installed-b"], half("pair", b"b", change=b"x"), half("pair", b"b", sequence=6),
                  *self.damaged(seeds["pair-b"], 40)]
        accepted = []
        for data in others:
            second.write_bytes(data)
            if self.refuses(REFUSED, check_uboot.check_pair, first, second)[0]:
                accepted.append(data)
        self.assertIn(seeds["pair-b"], accepted)
        self.assertNotIn(seeds["installed-b"], accepted)

        def plain(data):
            tree = parse(data)
            for path, content in walk(tree):
                for index, (name, value) in enumerate(content):
                    if name == "data":
                        at = value.index(STAMP)
                        content[index] = name, value[:at + 20] + b"?" + value[at + 21:at + 32] + value[at + 64:]
                    elif name == "value" and "/hash" in path:
                        content[index] = name, b""
            return tree

        for data in accepted:
            self.assertEqual(plain(data), plain(seeds["pair-a"]))

    def test_fit_payload(self):
        seed = small_fit()
        payload = check_fit.payload

        def read(path):
            return payload(str(path), "kernel-1", "kernel", 0x40200000, os="linux", compression="gzip", entry=0x40200000)

        quiet = mock.patch.dict(payload.__globals__, run=lambda *args: subprocess.check_output(args, stderr=subprocess.DEVNULL))
        quiet.start()
        self.addCleanup(quiet.stop)
        self.path.write_bytes(seed)
        self.assertEqual(read(self.path), noise("kernel", 600))
        for turn in range(150):
            if turn % 2:
                data = mutate(self.rng, seed)
            else:
                tree = parse(seed)
                reshape(self.rng, tree)
                data = fdt(tree, 0)
            self.path.write_bytes(data)
            took, result = self.refuses((OSError, ValueError, subprocess.CalledProcessError), read, self.path)
            if took:
                self.assertEqual(result, noise("kernel", 600))

    def test_newc_entries(self):
        self.assertEqual(check_fit.entries(ARCHIVE), linux_reads(ARCHIVE))
        headers = [match.start() for match in re.finditer(b"070701", ARCHIVE)]
        odd = (b"+0000001", b"-0000001", b"0x000001", b" 0000001", b"0_000001", b"00000001 ", b"FFFFFFFF",
               b"7FFFFFFF", b"00000000", b"00000001", b"00000005")
        for turn in range(3000):
            data = bytearray(ARCHIVE)
            if turn % 3 == 0:
                data = bytearray(mutate(self.rng, ARCHIVE))
            else:
                at = self.rng.choice(headers) + 6 + 8 * self.rng.randrange(13)
                if turn % 3 == 1:
                    data[at:at + 8] = self.rng.choice(odd)[:8]
                else:
                    data[at] = self.rng.choice(b"+ ")
            took, found = self.refuses(REFUSED, check_fit.entries, bytes(data))
            if took:
                self.assertEqual(found, linux_reads(bytes(data)), bytes(data))

    def test_elf(self):
        for static in (True, False):
            check_fit.elf("fixture", small_elf(), static)
        for turn in range(2000):
            data = bytearray(mutate(self.rng, small_elf((1, 4, 4))))
            if turn % 2:
                at, form = self.rng.choice(((32, "<Q"), (54, "<H"), (56, "<H")))
                value = self.rng.choice((0, 1, 56, 1 << 31, (1 << 63) - 1, 1 << 63, (1 << 64) - 1))
                if len(data) >= at + 8:
                    struct.pack_into(form, data, at, value % (1 << 8 * struct.calcsize(form)))
            self.refuses(REFUSED, check_fit.elf, "fixture", bytes(data), True)

    def test_base_archive(self):
        def zstd(data):
            return subprocess.run(["zstd", "-q", "-c"], input=data, check=True, stdout=subprocess.PIPE).stdout

        packed_archive = zstd(ARCHIVE)
        image = noise("before", 64) + packed_archive + noise("after", 64)
        self.assertEqual(check_fit.base_archive(image), ARCHIVE)
        self.assertEqual(check_fit.base_archive(zstd(b"not a cpio") + image), ARCHIVE)
        for wrong in (image + packed_archive, noise("before", 64)):
            with self.assertRaisesRegex(ValueError, "initramfs archives in the kernel"):
                check_fit.base_archive(wrong)
        for _ in range(100):
            took, found = self.refuses(REFUSED, check_fit.base_archive, mutate(self.rng, image))
            if took:
                self.assertTrue(found.startswith(b"070701"))

    def test_build_id(self):
        seed = system("mutation", 8192)
        self.assertEqual(len(make_record.build_id(seed)), 8)
        for turn in range(2000):
            data = bytearray(mutate(self.rng, seed, [range(8), range(40, 48), range(len(seed))]))
            if turn % 2 and len(data) >= 48:
                struct.pack_into("<Q", data, 40, self.rng.choice((0, 1, 4096, 4097, len(data), 1 << 63, (1 << 64) - 1)))
            took, found = self.refuses((OSError, ValueError), make_record.build_id, bytes(data))
            if took:
                used = (struct.unpack_from("<Q", data, 40)[0] + 4095) // 4096 * 4096
                self.assertTrue(0 < used <= len(data))
                self.assertEqual(data[used:], b"\xff" * (len(data) - used))
                self.assertEqual(found, hashlib.sha256(data[:used]).digest()[:8])

    def test_slot_record(self):
        for _ in range(2000):
            seq = self.rng.choice((-1, 0, 1, 2, 0xFFFFFFFE, 0xFFFFFFFF, 1 << 64))
            active = self.rng.choice("ab")
            bootable = self.rng.choice(("", "a", "b", "ab"))
            builds = {slot: noise(slot, 8) for slot in self.rng.choice(("", "a", "b", "ab", bootable, bootable))}
            took, found = self.refuses((OSError, ValueError), make_record.record, seq, active, bootable, builds)
            if took:
                self.assertEqual(len(found), 64)
                self.assertEqual(struct.unpack_from("<I", found, 60)[0], zlib.crc32(found[:60]))
                self.assertEqual(struct.unpack_from("<I", found, 8)[0], seq)
                self.assertTrue(1 <= seq <= make_record.SEQ_LAST and active in bootable and set(builds) == set(bootable))

    def test_scan(self):
        labels = set(scan.PATTERNS) | {"binary content", "a binary or key file"}
        for _ in range(1500):
            label, secret = self.rng.choice(SECRETS)
            data = mutate(self.rng, f"made up {secret} text\n".encode())
            found = scan.problems(self.rng.choice(("a.md", "a", "a.bin", ".img", "x/y.sh")), data)
            self.assertLessEqual(set(found), labels)
            text = data.decode("utf-8", "replace")
            if f" {secret} " in text and "\0" not in text and "\ufffd" not in text:
                self.assertTrue(label in found or found == ["a binary or key file"], data)


class NewUnitMutationTest(Library):
    def setUp(self):
        self.rng = random.Random(SEED)

    def taken(self, check, seed, rounds=300):
        found = [seed, *(mutate(self.rng, seed) for _ in range(rounds))]
        folder = Path(tempfile.mkdtemp(dir=self.work))
        arguments = []
        for turn, data in enumerate(found):
            (folder / str(turn)).write_bytes(data)
            arguments += [folder / str(turn), hashlib.sha256(data).hexdigest()]
        result = self.run_script(f'while [ $# -gt 0 ]; do ({check}) 2>/dev/null && echo "${{1##*/}}"; shift 2; done; :', *arguments)
        self.assertEqual(result.returncode, 0, result.stderr)
        accepted = [found[int(turn)] for turn in result.stdout.split()]
        self.assertEqual(accepted[:1], [seed])
        self.assertLess(len(accepted), len(found))
        return accepted

    def test_wifi_file(self):
        for data in self.taken('wpa_file "$1"', access_files()["wpa_supplicant.conf"]):
            self.assertTrue(1 <= len(data) <= 65536 and data.endswith(b"\n"))
            self.assertFalse(set(data) & set(b"\0\r"))
            self.assertIn(b"network={", data)
            self.assertIn(b"ssid=", data)

    def test_authorized_keys(self):
        for data in self.taken('key_list "$1"', access_files()["authorized_keys"]):
            lines = data.split(b"\n")
            self.assertEqual(lines.pop(), b"")
            self.assertTrue(1 <= len(lines) <= 4 and len(set(lines)) == len(lines))
            for line in lines:
                kind, key = line.split(b" ")
                blob = base64.b64decode(key, validate=True)
                self.assertEqual((kind, len(blob), blob[:19]),
                                 (b"ssh-ed25519", 51, u32(11) + b"ssh-ed25519" + u32(32)))

    def test_host_key(self):
        for data in self.taken('host_key "$1"', access_files()["dropbear_ed25519_host_key"]):
            self.assertEqual((len(data), data[:19]), (83, u32(11) + b"ssh-ed25519" + u32(64)))

    def test_mac_address(self):
        for data in self.taken('mac_file "$1"', access_files()["wlan-mac"]):
            self.assertRegex(data, rb"\A(?:[0-9a-f]{12}|(?:[0-9a-f]{2}:){5}[0-9a-f]{2})\n\Z")
            value = bytes.fromhex(data.decode().strip().replace(":", ""))
            self.assertFalse(value in (bytes(6), b"\xff" * 6) or value[0] & 1)

    def test_factory_list(self):
        for data in self.taken('factory_list "$1" "$2"', saved_list().encode()):
            lines = data.split(b"\n")
            self.assertEqual(lines.pop(), b"")
            named = [line[66:].decode() for line in lines if re.fullmatch(rb"[0-9a-f]{64}  [a-z_]+(\.bin)?", line)]
            self.assertEqual(sorted(named), sorted([*(f"{name}.bin" for name in transfer.SAVED), "unit"]))


@mock.patch.object(transfer.time, "sleep", lambda _: None)
class SerialMutationTest(unittest.TestCase):
    def rounds(self, work, check, rounds=250, allowed=(transfer.Refused,), shell=None, stuck=True):
        rng, accepted = random.Random(SEED), 0
        for turn in range(rounds + 1):
            echo = transfer.Echo("fake")
            echo.line = FakeLine(rng if turn else None, stuck=stuck and turn % 2 == 1, shell=shell)
            try:
                result = work(echo)
            except allowed:
                self.assertGreater(turn, 0, "the honest answer is refused")
                continue
            accepted += 1
            check(result)
        self.assertGreater(accepted, 1)

    def test_answer(self):
        def work(echo):
            echo.line.answer(honest("0a", ["stat"]))
            return echo.answer("0a", 30)

        self.rounds(work, lambda found: self.assertNotEqual(found[0], "ERR"), 1000,
                    (transfer.Refused, transfer.Noise, ValueError, IndexError))

    def test_call(self):
        self.rounds(lambda echo: echo.call("mtd"), lambda found: self.assertLessEqual(len(found[1]), 64))

    def test_hello(self):
        def check(state):
            self.assertTrue({"boot", "mem", "flash", "attached", "rolling", "job"} <= set(state))
            self.assertRegex(state["mem"], r"\A\d{1,12}\Z")
            self.assertIn(state["attached"], ("0", "1"))

        self.rounds(transfer.Echo.hello, check)

    def test_partitions(self):
        def check(found):
            self.assertEqual([entry["mtd"] for entry in found], list(range(8)))
            for entry in found:
                for name in ("size", "erase", "write", "oob"):
                    self.assertTrue(0 < entry[name] < 1 << 32)

        self.rounds(transfer.Echo.partitions, check)

    def test_stat(self):
        def check(found):
            if found:
                self.assertIsInstance(found[0], int)
                self.assertRegex(found[1], r"\A[0-9a-f]{64}\Z")

        self.rounds(lambda echo: echo.stat("out"), check)

    def test_get(self):
        def check(found):
            self.assertEqual(found, BLOCK)

        self.rounds(lambda echo: echo.get("out", 0, len(BLOCK)), check)

    def test_nand(self):
        def check(found):
            self.assertLessEqual(len(found[1]), ENTRY["erase"] // ENTRY["write"])

        self.rounds(lambda echo: echo.nand(ENTRY, 0, ENTRY["erase"]), check)

    def test_save_volumes(self):
        def work(echo):
            answers, shell = [], echo.shell
            echo.shell = lambda *words: answers.append(shell(*words)) or answers[-1]
            transfer.check_volumes(echo, transfer.SAVED)
            return answers[-1][1]

        def check(answer):
            found = [text.split() for text in answer.split(",")]
            for name, (index, blocks) in transfer.LAYOUT.items():
                self.assertEqual([fields for fields in found if fields[1:2] == [name]],
                                 [[str(index), name, str(blocks), str(transfer.LEB), "0", "0"]])

        self.rounds(work, check, 1000, shell=save_answer)

    def test_save_unit_and_hash(self):
        def volume(echo):
            found = transfer.volume_hash(echo, "cache")
            if found is None:
                raise transfer.Refused("no hash")
            return found

        self.rounds(transfer.confirmed_unit, lambda found: self.assertEqual(found, SHA), 1000, shell=save_answer, stuck=False)
        self.rounds(volume, lambda found: self.assertTrue(transfer.SHA.fullmatch(found), found), shell=save_answer)


if __name__ == "__main__":
    unittest.main()

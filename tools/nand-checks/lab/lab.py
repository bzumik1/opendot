#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
import argparse
import contextlib
import fcntl
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import time
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
CHECKS = os.path.dirname(HERE)
REPO = os.path.abspath(os.path.join(CHECKS, "..", ".."))
sys.path.insert(0, os.path.join(REPO, "tools", "uboot-ota-qemu"))
sys.path.insert(0, os.path.join(REPO, "tools", "ubi-guard-qemu"))

import guard_test as guard
import nand

OUT = os.path.abspath(os.environ.get("NAND_LAB_OUT", os.path.join(REPO, "out", "nand-lab")))
IMAGE = os.environ.get("NAND_LAB_IMAGE", "opendot-usb-flasher-tools:latest")
BUILD = os.path.join(OUT, "build")
RUN = os.path.join(OUT, "run")
KERNELS = {
    name: os.path.abspath(os.environ.get(
        "NAND_LAB_" + name.upper(),
        os.path.join(REPO, "out", "ubi-guard", "kernel-" + name, "out", "arch", "arm64", "boot", "Image")))
    for name in ("guarded", "unguarded")
}
CMDLINE = "console=ttyAMA0 loglevel=1 printk.devkmsg=on panic=-1 mem=256M synthnand.phys=0x60000000"
TIMEOUT = 600
MOVABLE = ("boot_a", "boot_b", "system_a", "system_b", "cache", "userdata")
SYSTEM = {"a": "system_a", "b": "system_b"}
BOOTS = {
    "a": {"slot": b"a\0", "trial": b"\0\0\0\0", "reason": b"normal\0"},
    "b": {"slot": b"b\0", "trial": b"\0\0\0\0", "reason": b"normal\0"},
    "trial": {"slot": b"a\0", "trial": b"\0\0\0\1", "reason": b"trial\0"},
    "noslot": {"slot": None, "trial": b"\0\0\0\0", "reason": b"normal\0"},
}
FORBIDDEN = re.compile(r"Kernel panic|BUG:|WARNING:|Oops|Call trace|Unable to handle|Internal error")
TORN_READ = re.compile(r"ubi0 error: ubi_io_read: error -74 \(ECC error\) while reading")
CUTS = {
    "cache": (("vid", 1, "none", 11), ("vid", 1, "part", 11), ("data", 1, "none", 11),
              ("data", 1, "part", 11), ("data", 2, "full", 11), ("erase", 1, "part", 11),
              ("ec", 1, "part", -1)),
    "move": (("vid", 1, "part", 9), ("data", 1, "part", 9), ("data", 30, "none", 9),
             ("data", 63, "none", 9), ("data", 63, "part", 9), ("erase", 1, "part", 9),
             ("erase", 1, "full", 9), ("ec", 1, "part", -1)),
}


def record(seq):
    body = struct.pack("<IHHIBBB", 0x5242444F, 1, 64, seq, 0, 1, 3).ljust(60, b"\0")
    return (body + struct.pack("<I", zlib.crc32(body))).ljust(4096, b"\xff")


RECORD = record(7)


class Seed:
    def __init__(self):
        self.path = os.path.join(RUN, "seed.nand")
        nand.create(self.path, {("cache", 0): RECORD, ("cache", 1): RECORD}, b"\xa5" * nand.PAGE)
        flash = nand.Nand(self.path)
        self.where = flash.map()
        self.seq = {key: flash.vid(pebs[-1]).sqnum for key, pebs in self.where.items()}
        self.crc = {}
        for name in SYSTEM.values():
            data = nand.Nand(self.path).volume(name, self.where)
            self.crc[name] = (len(data), zlib.crc32(data))

    def key(self, name):
        return nand.LAYOUT if name == "table" else nand.IDS[name]

    def peb(self, name, lnum):
        return self.where[self.key(name), lnum][-1] - nand.HEAD

    def block(self, name, lnum):
        return "%s:%d PEB %d ec 4 seq %d copy 0" % (
            name, lnum, self.peb(name, lnum), self.seq[self.key(name), lnum])

    def stayed(self, name, lnum):
        return "STAYED %s:%d PEB %d ec 4 seq %d" % (
            name, lnum, self.peb(name, lnum), self.seq[self.key(name), lnum])


class Log:
    def __init__(self, rc, lines, seconds):
        self.rc, self.lines, self.seconds = rc, lines, seconds
        self.out, self.status, self.state, self.crc, self.peek = {}, {}, {}, {}, {}
        self.errors, self.kernel, self.hooks = [], [], []
        self.end = False
        self.fail = []
        for line in lines:
            at = line.find("@@ ")
            if at < 0:
                if FORBIDDEN.search(line):
                    self.kernel.append(line)
                continue
            kind, _, rest = line[at + 3:].partition(" ")
            tag, _, text = rest.partition(" ")
            if kind == "O":
                self.out.setdefault(tag, []).append(text)
            elif kind == "X":
                self.status[tag] = int(text.split()[0])
            elif kind == "S":
                key, _, value = text.partition(" ")
                if value.isdigit():
                    self.state.setdefault(tag, {})[key] = int(value)
            elif kind == "C":
                length, value = text.split()
                self.crc[tag] = (int(length), int(value, 16))
            elif kind == "P":
                self.peek[tag] = text
            elif kind == "H":
                self.hooks.append(rest)
            elif kind == "E":
                self.errors.append(rest)
            elif kind == "K":
                self.kernel.append(rest)
            elif kind == "END":
                self.end = True

    def bad(self, message):
        self.fail.append(message)

    def healthy(self, end=True, torn=False):
        if self.rc:
            self.bad("qemu ended with %d" % self.rc)
        if self.end != end:
            self.bad("the guest %s" % ("did not finish" if end else "finished although the power was to be cut"))
        self.fail += ["guest: " + text for text in self.errors]
        for at, text in enumerate(self.kernel):
            before, after = self.kernel[max(0, at - 3):at], self.kernel[at + 1:at + 2]
            expected = (torn and "Call trace" in text and any(TORN_READ.search(line) for line in before)
                        and any("ubi_io_read+" in line for line in after))
            if FORBIDDEN.search(text) and not expected:
                self.fail.append("kernel: " + text)

    def want(self, tag, status, *patterns):
        text = "\n".join(self.out.get(tag, []))
        if self.status.get(tag) != status:
            self.bad("%s: exit %s instead of %d: %s" % (tag, self.status.get(tag), status, text[-400:]))
            return
        at = 0
        for pattern in patterns:
            found = re.compile(pattern, re.M).search(text, at)
            if not found:
                self.bad("%s: no %r in order in: %s" % (tag, pattern, text[-600:]))
                return
            at = found.end()

    def line(self, tag, status, text):
        self.want(tag, status, "^" + re.escape(text) + "$")

    def quiet(self, tag):
        counts = self.state.get(tag)
        if not counts:
            self.bad("%s: no synthetic NAND counters" % tag)
            return
        wrote = {name: counts[name] for name in ("ec", "vid", "data", "erase") if counts[name]}
        if wrote:
            self.bad("%s: the flash was written: %s" % (tag, wrote))


class Lab:
    def __init__(self):
        self.count = 0
        self.cpio_base = None
        self.failures = []
        self.cases = 0

    def docker(self, args):
        subprocess.run(["docker", "run", "--rm", "--init", "--pull=never", "--network=none", "--cap-drop", "ALL",
                        "--security-opt", "no-new-privileges", "--user", "0", "--tmpfs", "/tmp"] + args, check=True)

    def build(self):
        os.makedirs(BUILD, exist_ok=True)
        os.makedirs(os.path.join(RUN, "logs"), exist_ok=True)
        subprocess.run([os.path.join(CHECKS, "build.sh"), BUILD], check=True,
                       env=dict(os.environ, NAND_CHECK_IMAGE=IMAGE))
        self.docker(["-v", HERE + ":/src:ro", "-v", BUILD + ":/out", "--entrypoint", "aarch64-linux-gnu-gcc", IMAGE,
                     "-static", "-Os", "-Wall", "-Wextra", "-Werror", "-o", "/out/init", "/src/guest.c"])
        guard.RUN, guard.TOOLS = RUN, IMAGE
        dtbs = guard.Dtbs()
        self.dtb = {name: dtbs.want(props) for name, props in BOOTS.items()}
        dtbs.build()
        for name, image in KERNELS.items():
            with open(image, "rb") as source:
                print("kernel %s: SHA-256 %s" % (name, hashlib.sha256(source.read()).hexdigest()))

    def cpio(self, steps):
        def data(path):
            with open(path, "rb") as source:
                return source.read()

        entries = [(name, 0o040755, b"", (0, 0)) for name in ("dev", "proc", "sys")]
        entries += [("dev/console", 0o020600, b"", (5, 1)),
                    ("init", 0o100755, data(os.path.join(BUILD, "init")), (0, 0)),
                    ("nand-check", 0o100755, data(os.path.join(BUILD, "nand-check")), (0, 0)),
                    ("steps", 0o100644, ("\n".join(steps) + "\n").encode(), (0, 0)),
                    ("rec", 0o100644, RECORD, (0, 0)),
                    ("rec_other", 0o100644, record(8), (0, 0))]
        return guard.newc(entries)

    def boot(self, tag, ram, steps, boot="a", kernel="guarded"):
        self.count += 1
        name = "nand-lab-%d-%d" % (os.getpid(), self.count)
        with open(os.path.join(RUN, tag + ".cpio"), "wb") as out:
            out.write(self.cpio(steps))
        qemu = ("exec timeout -k 10 %d qemu-system-aarch64 -M virt,gic-version=3,memory-backend=ram0 "
                "-cpu cortex-a55 -smp 1 -m 1088M "
                "-object memory-backend-file,id=ram0,size=1088M,mem-path=/data/%s,share=on "
                "-nodefaults -no-user-config -no-reboot -nic none -display none -monitor none "
                "-serial stdio -kernel /Image -initrd /data/%s.cpio -dtb /data/dtb/%s -append %s"
                % (TIMEOUT, os.path.basename(ram), tag, self.dtb[boot], shlex.quote(CMDLINE)))
        args = ["docker", "run", "--name", name, "--init"] + guard.HARD + [
            "--cpus", "1", "--memory", "1800m", "--tmpfs", "/run:size=16m", "-v", RUN + ":/data",
            "-v", KERNELS[kernel] + ":/Image:ro", "--entrypoint", "nice", IMAGE, "-n", "19", "sh", "-c", qemu]
        log = os.path.join(RUN, "logs", tag + ".txt")
        started = time.time()
        with open(log, "wb") as out:
            process = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT)
            try:
                rc = process.wait(timeout=TIMEOUT + 60)
            finally:
                if process.poll() is None:
                    subprocess.run(["docker", "kill", name], capture_output=True)
                    process.wait()
        with open(log, "rb") as source:
            lines = source.read().decode("utf-8", "replace").replace("\r", "").split("\n")
        os.unlink(os.path.join(RUN, tag + ".cpio"))
        return Log(rc, lines, time.time() - started)

    def fresh(self, seed, tag):
        path = os.path.join(RUN, tag + ".nand")
        if os.path.exists(path):
            os.unlink(path)
        nand.clone(seed.path, path)
        return path

    def report(self, name, fail, seconds):
        self.cases += 1
        print("%s %s (%.0f s)" % ("FAIL" if fail else "PASS", name, seconds), flush=True)
        for message in fail:
            print("     " + message.replace("\n", "\n     "), flush=True)
        if fail:
            self.failures.append(name)


def healthy(lab, seed, slot):
    other = "b" if slot == "a" else "a"
    moves = [("m1", "boot_" + other, 3), ("m2", "system_" + other, 5), ("m3", "boot_" + slot, 3),
             ("m4", "system_" + slot, 5), ("m5", "userdata", 100), ("m6", "cache", 5)]
    steps = ["attach", "nc list list", "nc uboot list uboot_b", "nc table list table", "proc logreset",
             "nc s0 stay uboot_b 0", "nc s1 stay table 0", "nc s2 stay table 1", "state stay"]
    steps += ["nc %s move %s %d" % move for move in moves]
    steps += ["nc r1 refused system_" + other, "nc r2 refused boot_" + other, "nc cache cut-cache 5",
              "nc move cut-move 5", "crc system /dev/ubi0_%d" % nand.IDS[SYSTEM[slot]], "sleep 2000"]
    tag = "healthy-" + slot
    ram = lab.fresh(seed, tag)
    log = lab.boot(tag, ram, steps, slot)
    log.healthy()
    for index, (name, lebs) in enumerate(nand.VOLUMES):
        highest = max(seed.seq[index, lnum] for lnum in range(lebs))
        log.line("list", 0, "%2d %-9s %3d LEB, %3d mapped, ec 4 to 4, highest seq %d"
                 % (index, name, lebs, lebs, highest))
    for lnum in range(2):
        log.line("list", 0, seed.block("table", lnum))
        log.line("table", 0, seed.block("table", lnum))
    for lnum in range(4):
        log.line("uboot", 0, seed.block("uboot_b", lnum))
    log.line("s0", 0, seed.stayed("uboot_b", 0))
    log.line("s1", 0, seed.stayed("table", 0))
    log.line("s2", 0, seed.stayed("table", 1))
    log.quiet("stay")
    for tag_, name, lnum in moves:
        log.want(tag_, 0, r"^MOVED %s:%d PEB %d -> \d+$" % (name, lnum, seed.peb(name, lnum)))
    for tag_, name in (("r1", "system_" + other), ("r2", "boot_" + other)):
        last = dict(nand.VOLUMES)[name] - 1
        log.want(tag_, 0, "^the kernel answered EPERM to the volume update of %s$" % name,
                 "^PASS %s: EPERM, upd_marker 0, corrupted 0, both table blocks and LEB 0 and %d unchanged$"
                 % (name, last))
    log.want("cache", 0, "^WAIT$", "^CUT NOW$", r"^1 s: \d+ writes, a write was running \d+ % of the time$",
             "^TOO LATE$", r"^\d+ writes, a write was running \d+ % of \d+ ms$",
             "^PASS: both record copies are as before$")
    log.want("move", 0, "^WAIT$", "^reading system_%s, 508 blocks are mapped$" % slot, "^CUT NOW$",
             r"^1 s: moved \d+, queued \d+ of 508$", "^TOO LATE$", r"^moved \d+ of \d+ queued blocks in \d+ ms",
             r"^PASS: moved \d+ blocks of system_%s, SHA-256 unchanged$" % slot)
    if log.crc.get("system") != seed.crc[SYSTEM[slot]]:
        log.bad("the running system volume read through UBI is not what it was")
    print("     " + " | ".join(line for tag_ in ("cache", "move") for line in log.out.get(tag_, [])[-3:]))
    lab.report(tag, log.fail, log.seconds)
    return tag, ram, slot


def refusals(lab, seed):
    plain = [
        ("usage1", "", "^usage: nand-check"), ("usage2", "bogus", "^usage: nand-check"),
        ("usage3", "move boot_a", "^usage: nand-check"),
        ("a1", "move uboot_a 0", "only boot_\\*, system_\\*, cache and userdata are moved"),
        ("a2", "move misc 0", "are moved"), ("a3", "move table 0", "are moved"), ("a4", "move nosuch 0", "are moved"),
        ("a5", "move boot_a 53", "boot_a has the LEBs 0 to 52"), ("a6", "move boot_a -1", "has the LEBs"),
        ("a7", "move boot_a 1x", "has the LEBs"),
        ("a8", "stay uboot_a 0", "only stay uboot_b LEB and stay table"), ("a9", "stay system_a 0", "only stay"),
        ("b1", "stay table 2", "table has the LEBs 0 to 1"), ("b2", "stay uboot_b 4", "uboot_b has the LEBs 0 to 3"),
        ("b3", "refused uboot_b", "only boot_\\* and system_\\* of the inactive slot"),
        ("b4", "refused cache", "of the inactive slot"),
        ("b5", "refused system_a", "system_a belongs to the running slot a"),
        ("b6", "refused boot_a", "boot_a belongs to the running slot a"),
        ("b7", "cut-cache 0", "SECONDS is 1 to 30"), ("b8", "cut-cache 31", "SECONDS is 1 to 30"),
        ("b9", "cut-move 0", "SECONDS is 1 to 30"), ("c1", "cut-move 5s", "SECONDS is 1 to 30"),
        ("c2", "list nosuch", "unknown volume"),
    ]
    fakes = [
        ("f1", "-", "this kernel has no write guard"), ("f2", "cachex", 'the write guard says "cachex"'),
        ("f3", "none", 'the write guard says "none"'), ("f4", "cache ubi0/mtd_num=6", "ubi0 is not on mtd7"),
        ("f5", "cache ubi0/ro_mode=1", "ubi0 is read-only"),
        ("f6", "cache ubi0/volumes_count=16", "ubi0 does not have 17 volumes"),
        ("f7", "cache ubi0_11/name=cash", "volume 11 is not cache"),
        ("f8", "cache ubi0_16/reserved_ebs=4", "volume scp_b does not have 5 LEBs"),
        ("f9", "cache ubi0_0/usable_eb_size=126976", "volume uboot_a does not have the LEB size 258048"),
    ]
    steps = ["attach", "proc logreset"]
    steps += ["nc %s %s" % (tag, args) for tag, args, _ in plain]
    for tag, fake, _ in fakes:
        steps += ["fake " + fake, "nc %s stay uboot_b 0" % tag, "unfake"]
    steps += ["fake cache+boot_a+system_a", "nc g1 refused system_b", "nc g2 refused system_a", "unfake",
              "state quiet",
              "holdro 8", "nc h1 refused boot_b", "drop", "hold 8", "nc h2 refused boot_b", "drop",
              "hold 11", "nc h3 cut-cache 5", "drop",
              "comm opendot-ubi-ins", "nc h4 cut-cache 5", "nc h5 cut-move 5", "uncomm",
              "ebch 11 1", "nc i1 cut-cache 5", "ebch 11 1 /rec_other", "nc i2 cut-cache 5", "ebch 11 1 /rec",
              "ebch 11 0", "nc i3 cut-cache 5", "ebch 11 0 /rec",
              "unmap 8 40", "sleep 2000", "nc j1 move boot_b 40", "nc j2 list boot_b"]
    ram = lab.fresh(seed, "refusals")
    log = lab.boot("refusals", ram, steps)
    log.healthy()
    for tag, _, pattern in plain:
        log.want(tag, 2, pattern)
    for tag, _, pattern in fakes:
        log.want(tag, 2, "^REFUSED: " + pattern)
    log.want("g1", 2, 'the write guard does not list system_b: "cache boot_a system_a"')
    log.want("g2", 2, "belongs to the running slot a")
    log.quiet("quiet")
    log.want("h1", 4, "^NOT TESTED boot_b: the volume is in use$")
    log.want("h2", 2, "cannot open boot_b for writing")
    log.want("h3", 2, "cannot open cache for writing")
    log.want("h4", 2, "an update is being installed")
    log.want("h5", 2, "an update is being installed")
    log.want("i1", 2, "record copy 1 is not valid")
    log.want("i2", 2, "the two record copies differ")
    log.want("i3", 2, "record copy 0 is not valid")
    log.want("j1", 2, "boot_b:40 is not mapped, nothing to move")
    log.want("j2", 0, "^boot_b:40 unmapped$")
    lab.report("refusals", log.fail, log.seconds)


def guards(lab, seed):
    for boot, text in (("trial", "cache"), ("noslot", "none")):
        tag = "guard-" + boot
        steps = ["attach", "proc logreset", "nc s stay uboot_b 0", "nc r refused system_b", "nc l list uboot_b",
                 "state quiet"]
        log = lab.boot(tag, lab.fresh(seed, tag), steps, boot)
        log.healthy()
        if boot == "trial":
            log.line("s", 0, seed.stayed("uboot_b", 0))
            log.want("r", 2, 'the write guard does not list system_b: "cache"')
        else:
            log.want("s", 2, 'the write guard says "none"')
            log.want("r", 2, 'the write guard says "none"')
        log.line("l", 0, seed.block("uboot_b", 0))
        log.quiet("quiet")
        lab.report(tag, log.fail, log.seconds)


def parked(vol, extra=()):
    return ["proc arm park data 1 none 1 %d" % vol] + list(extra)


def differ(vol, lnum):
    return ["alarm 3000 kill STOP", "alarm 3500 proc release", "alarm 6000 ebch %d %d" % (vol, lnum),
            "alarm 7000 kill CONT"]


def signals(lab, seed):
    steps = ["attach",
             "hook CUT+NOW kill INT", "nc i1 cut-cache 10",
             "hook CUT+NOW kill HUP", "nc i2 cut-move 10", "sleep 3000",
             "alarm 2000 kill INT", "nc i3 stay uboot_b 0"]
    steps += parked(9, ["alarm 2000 kill TERM", "nc i4 move system_a 400", "state p4", "proc release", "sleep 2000"])
    steps += parked(9, ["nc w1 move system_a 401", "state p1", "proc release", "sleep 2000"])
    steps += parked(10, differ(10, 13) + ["nc w2 move system_b 13"])
    log = lab.boot("signals", lab.fresh(seed, "signals"), steps)
    log.healthy()
    log.want("i1", 4, "^CUT NOW$", "^TOO LATE$", "^STOPPED by signal 2, both record copies are as before$")
    log.want("i2", 4, "^CUT NOW$", "^TOO LATE$", r"^STOPPED by signal 1 after \d+ of \d+ queued moves")
    log.want("i3", 4, "^STOPPED by signal 2, nothing is verified$")
    log.want("i4", 4, "^STOPPED by signal 15, nothing is verified$")
    for tag in ("p4", "p1"):
        if log.state.get(tag, {}).get("parked") != 1:
            log.bad("%s: the move was not held back by the synthetic NAND" % tag)
    log.want("w1", 1, r"^FAILED system_a:401 is still in PEB %d after 30 s$" % seed.peb("system_a", 401))
    log.want("w2", 1, r"^FAILED system_b:13: the contents differ after the move from PEB %d$"
             % seed.peb("system_b", 13))
    lab.report("signals", log.fail, log.seconds)


def unguarded(lab, seed):
    commands = [("u1", "stay uboot_b 0"), ("u2", "stay table 0"), ("u3", "move system_b 3"),
                ("u4", "refused system_b"), ("u5", "cut-cache 5"), ("u6", "cut-move 5")]
    steps = ["attach", "proc logreset"] + ["nc %s %s" % item for item in commands]
    steps += ["nc u7 list uboot_b", "state quiet"]
    log = lab.boot("unguarded", lab.fresh(seed, "unguarded"), steps, "a", "unguarded")
    log.healthy()
    for tag, _ in commands:
        log.want(tag, 2, "^REFUSED: this kernel has no write guard$")
    log.line("u7", 0, seed.block("uboot_b", 0))
    log.quiet("quiet")
    lab.report("unguarded", log.fail, log.seconds)

    steps = ["attach", "fake cache+boot_b+system_b",
             "nc p1 stay uboot_b 0", "nc p2 stay table 0", "nc p3 stay table 1"]
    steps += parked(12, differ(12, 100) + ["nc w3 move userdata 100"])
    steps += ["unmap 9 7 507", "sleep 5000", "nc e2 cut-move 5", "nc p4 refused system_b"]
    steps += ["unfake", "fake cache+boot_a+system_a", "nc p5 refused system_a", "unfake"]
    steps += ["fake cache+boot_b+system_b", "unmap 8 0 52", "sleep 3000", "nc e1 refused boot_b"]
    log = lab.boot("control", lab.fresh(seed, "control"), steps, "a", "unguarded")
    log.healthy()
    for tag, name, lnum in (("p1", "uboot_b", 0), ("p2", "table", 0), ("p3", "table", 1)):
        log.want(tag, 1, r"^%s:%d moved from PEB %d to \d+$" % (name, lnum, seed.peb(name, lnum)),
                 "^FAILED: a protected block did not stay; the guard does not work$")
    log.want("w3", 4, "^CHANGED, choose another block: userdata:100 has other contents now$")
    log.want("e2", 2, "system_a has only 7 mapped blocks")
    log.want("p4", 1, "^DANGER: the kernel ACCEPTED a volume update of system_b.$",
             "^FAILED: volume update accepted$")
    log.want("p5", 2, "system_a belongs to the running slot a")
    log.want("e1", 2, "boot_b has no mapped block to compare")
    lab.report("control", log.fail, log.seconds)


def cut(lab, seed, kind, number, point):
    what, nth, torn, vol = point
    tag = "cut-%s-%d-%s-%d-%s" % (kind, number, what, nth, torn)
    ram = lab.fresh(seed, tag)
    first = lab.boot(tag, ram, ["attach", "hook CUT+NOW proc arm reset %s %d %s 1 %d" % (what, nth, torn, vol),
                                "nc c cut-%s 10" % kind, "state c"])
    first.healthy(end=False)
    if "CUT NOW" not in first.out.get("c", []):
        first.bad("the power was not cut after CUT NOW: %s" % first.out.get("c", [])[-5:])
    if not any(hook.startswith("c proc") for hook in first.hooks) or "c" in first.status:
        first.bad("the armed cut did not end the run")
    second = lab.boot(tag + "-again", ram, [
        "attach", "sleep 3000", "nc l list cache", "peek r0 /dev/ubi0_11 0", "peek r1 /dev/ubi0_11 %d" % nand.LEB,
        "crc system /dev/ubi0_9"])
    second.healthy(torn=torn == "part")
    for copy in ("r0", "r1"):
        if second.peek.get(copy) != RECORD[:64].hex():
            second.bad("record copy %s is not the record" % copy[1])
    if second.crc.get("system") != seed.crc["system_a"]:
        second.bad("the running system volume read through UBI is not what it was")
    second.want("l", 0, "^cache:0 PEB", "^cache:1 PEB")
    lab.report(tag, first.fail + second.fail, first.seconds + second.seconds)
    return tag, ram, "a"


def places(seed, ram):
    fail = []
    flash = nand.Nand(ram)
    where = flash.map()
    before = nand.Nand(seed.path)
    fixed = [nand.LAYOUT] + [index for index, (name, _) in enumerate(nand.VOLUMES) if name not in MOVABLE]
    for key in sorted(seed.where):
        if key[0] not in fixed:
            continue
        if where.get(key) != seed.where[key]:
            fail.append("volume %d LEB %d changed its place" % key)
            continue
        peb = where[key][-1]
        try:
            if flash.leb(peb) != before.leb(peb) or flash.erase_count(peb) != before.erase_count(peb):
                fail.append("volume %d LEB %d changed" % key)
        except nand.ReadError as error:
            fail.append("volume %d LEB %d cannot be read: %s" % (key + (error,)))
    for lnum in range(2):
        try:
            data = flash.leb(flash.best(where[nand.IDS["cache"], lnum]))[:len(RECORD)]
        except (KeyError, nand.ReadError) as error:
            data = str(error)
        if data != RECORD:
            fail.append("record copy %d in the flash is not the record" % lnum)
    return fail


def make_dump(path, folder):
    os.makedirs(folder)
    flash = nand.Nand(path)
    spare = b"\xff" * 256
    images = [range(block, block + 1) for block in range(7)] + [range(nand.HEAD, nand.END)]
    sums, partitions, pieces = [], [], {}
    with open(path, "rb") as source:
        for mtd, blocks in enumerate(images):
            digest = hashlib.sha256()
            ecc = []
            with open(os.path.join(folder, "mtd%d.bin" % mtd), "wb") as out:
                for index, peb in enumerate(blocks):
                    flags = flash.flags[peb * nand.FLAGS:(peb + 1) * nand.FLAGS]
                    data = b"\xff" * nand.PEB
                    if any(flags):
                        source.seek(nand.FLASH_AT + peb * nand.PEB)
                        data = source.read(nand.PEB).translate(nand.INVERT)
                    ecc += [index * nand.PEB + page * nand.PAGE for page in range(nand.PAGES)
                            if nand.TORN in (flags[2 * page] & 0x7F, flags[2 * page + 1] & 0x7F)]
                    raw = b"".join(data[at:at + nand.PAGE] + spare for at in range(0, nand.PEB, nand.PAGE))
                    out.write(raw)
                    digest.update(raw)
            sums.append("%s  mtd%d.bin\n" % (digest.hexdigest(), mtd))
            partitions.append(dict(mtd=mtd, name="mtd%d" % mtd, size=len(blocks) * nand.PEB, erase=nand.PEB,
                                   write=nand.PAGE, oob=len(spare)))
            pieces[str(mtd)] = [dict(sha256="0" * 64, ecc=ecc)]
    with open(os.path.join(folder, "manifest.json"), "w") as out:
        json.dump(dict(version=1, piece=nand.PEB, partitions=partitions, pieces=pieces), out)
    with open(os.path.join(folder, "SHA256SUMS"), "w") as out:
        out.write("".join(sums))


def verify(lab, seed, results):
    before = os.path.join(RUN, "dump-before")
    after = os.path.join(RUN, "dump-after")
    for folder in (before, after):
        shutil.rmtree(folder, ignore_errors=True)
    make_dump(seed.path, before)
    tool = [sys.executable, "-I", os.path.join(CHECKS, "nand-dump-compare.py"), "compare", before, after,
            "--same", ",".join(MOVABLE)]
    for tag, ram, _ in results:
        started = time.time()
        fail = places(seed, ram)
        make_dump(ram, after)
        answer = subprocess.run(tool, capture_output=True, text=True)
        with open(os.path.join(RUN, "logs", tag + "-compare.txt"), "w") as out:
            out.write(answer.stdout + answer.stderr)
        if answer.returncode:
            fail.append("compare ended with %d: %s" % (answer.returncode, (answer.stdout + answer.stderr)[-600:]))
        shutil.rmtree(after)
        lab.report(tag + " flash", fail, time.time() - started)
    shutil.rmtree(before)


@contextlib.contextmanager
def locked(path):
    if not path:
        yield
        return
    with open(path, "a") as handle:
        print("waiting for %s" % path, flush=True)
        fcntl.flock(handle, fcntl.LOCK_EX)
        started = time.time()
        try:
            yield
        finally:
            print("held %s for %.0f s" % (path, time.time() - started), flush=True)


def main():
    groups = ("healthy", "refusals", "guards", "signals", "unguarded", "cut-cache", "cut-move")
    parser = argparse.ArgumentParser()
    parser.add_argument("--only", action="append", choices=groups)
    parser.add_argument("--lock")
    options = parser.parse_args()
    wanted = options.only or groups
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    lab = Lab()
    lab.build()
    seed = Seed()
    results = []
    with locked(options.lock):
        if "healthy" in wanted:
            results += [healthy(lab, seed, "a"), healthy(lab, seed, "b")]
        for name, run in (("refusals", refusals), ("guards", guards), ("signals", signals),
                          ("unguarded", unguarded)):
            if name in wanted:
                run(lab, seed)
        for kind in ("cache", "move"):
            if "cut-" + kind in wanted:
                results += [cut(lab, seed, kind, number, point) for number, point in enumerate(CUTS[kind])]
    if results:
        verify(lab, seed, results)
    print("%d cases, %d failed %s" % (lab.cases, len(lab.failures), " ".join(lab.failures)))
    return 1 if lab.failures else 0


if __name__ == "__main__":
    sys.exit(main())

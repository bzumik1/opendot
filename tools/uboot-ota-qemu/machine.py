import hashlib
import os
import re
import shlex
import struct
import subprocess
import threading
import time
import zlib

import fdt
import nand as N

TOOLS = os.environ.get(
    "GUARD_TOOLS_IMAGE",
    "sha256:90330e94263f7f3ff9f2ebbf8d4df58430cc487bdd18fb0305890ec03692e43e")
HARD = ["--rm", "--pull=never", "--network", "none", "--cap-drop", "ALL",
        "--security-opt", "no-new-privileges", "--read-only", "--user", "0"]
MACHINE = ("-M virt,gic-version=3%s -cpu cortex-a55 -smp 1 -m 1088M -nodefaults "
           "-no-user-config -no-reboot -nic none -display none -monitor none")
KERNEL_LINE = ("console=ttyAMA0 loglevel=5 printk.devkmsg=on mem=256M panic=-1 "
               "synthnand.phys=0x60000000 synthnand.cannoli=1")
FORBIDDEN = re.compile(r"Kernel panic|BUG:|WARNING:|Oops|Call trace|Unable to handle|"
                       r"general protection|segfault|rcu:|Internal error|not syncing|panicked")
FLASH_ERRORS = ("ubi_io_read", "ubi_io_write", "do_sync_erase", "ubi_io_sync_erase",
                "__erase_worker", "atomic_leb_change")
STAMP = re.compile(r"^\[\s*\d+\.\d+\]\s*")
BL2 = hashlib.sha256(b"synthetic BL2").digest() * (0x20000 // 32)
BL2_ARG = "%d:%s" % (len(BL2), hashlib.sha256(BL2).hexdigest())
SEQUENCE = 7
COMMITTED = {"slot": "a", "reason": "normal", "trial": 0, "fail": 0}


def cache_record():
    head = struct.pack("<IHHIBBBBQ8s8s", 0x5242444F, 1, 64, SEQUENCE, 0, 7, 3, 0,
                       1700000000, b"build-a\0", b"build-b\0").ljust(60, b"\0")
    return (head + struct.pack("<I", zlib.crc32(head))).ljust(N.PAGE, b"\xff")


def newc(entries):
    out = bytearray()
    for index, (name, mode, data, device) in enumerate(entries + [("TRAILER!!!", 0, b"", (0, 0))]):
        raw = name.encode() + b"\0"
        fields = (index + 1, mode, 0, 0, 1, 0, len(data), 0, 0) + device + (len(raw), 0)
        out += b"070701" + b"".join(b"%08x" % f for f in fields) + raw
        out += b"\0" * (-len(out) % 4)
        out += data
        out += b"\0" * (-len(out) % 4)
    return bytes(out)


class Run:
    def __init__(self, code, text, seconds):
        self.code = code
        self.seconds = seconds
        self.facts = {}
        self.order = []
        self.ops = []
        self.nand = {}
        self.kernel = []
        for line in text.replace("\r", "").split("\n"):
            line, _, rest = STAMP.sub("", line).partition("\x1e")
            if rest:
                self.kernel.append(STAMP.sub("", rest))
            kind, _, rest = line.partition(" ")
            if kind == "LAB":
                name, _, value = rest.partition(" ")
                self.facts.setdefault(name, []).append(value)
                self.order.append(rest)
            elif kind == "LOG":
                self.ops.append(rest)
            elif kind == "NAND":
                name, _, value = rest.partition(" ")
                self.nand[name] = int(value)
            elif line:
                self.kernel.append(line)

    def get(self, name, default=None):
        return self.facts.get(name, [default])[-1]

    def status(self, name):
        for line in self.facts.get("status", []):
            if line.startswith(name + " "):
                return line[len(name) + 1:]
        return None

    def bad_kernel_lines(self):
        bad = []
        for at, line in enumerate(self.kernel):
            if FORBIDDEN.search(line) and not (
                    line == "Call trace:" and self.is_flash_error(self.kernel[at + 1:at + 7])):
                bad.append(line)
            if "read-only mode" in line and not (self.nand.get("fired") or self.nand.get("dead")):
                bad.append(line)
        return bad

    @staticmethod
    def is_flash_error(frames):
        names = [frame.strip().split("+")[0] for frame in frames]
        return "dump_stack" in names[:-1] and names[names.index("dump_stack") + 1] in FLASH_ERRORS


class Machine:
    def __init__(self, out, kernel, guest, limit=240):
        self.run = os.path.join(out, "run")
        self.logs = os.path.join(out, "logs")
        os.makedirs(self.run, exist_ok=True)
        os.makedirs(self.logs, exist_ok=True)
        self.kernel = kernel
        self.limit = limit
        self.lock = threading.Lock()
        self.count = 0
        self.trees = {}
        with open(guest, "rb") as f:
            program = f.read()
        nothing = (0, 0)
        entries = [(name, 0o040755, b"", nothing)
                   for name in ("dev", "proc", "sys", "etc", "etc/opendot")]
        entries += [("dev/console", 0o020600, b"", (5, 1)), ("init", 0o100755, program, nothing)]
        with open(os.path.join(self.run, "init.cpio"), "wb") as f:
            f.write(newc(entries))
        self.base = self.dump()

    def docker(self, script, extra, log, limit):
        with self.lock:
            self.count += 1
            name = "uboot-lab-%d-%d" % (os.getpid(), self.count)
        command = ["docker", "run", "--name", name] + HARD + [
            "--cpus", "1", "--memory", "1800m", "--tmpfs", "/run:size=16m",
            "-v", self.run + ":/data"] + extra + [
            "--entrypoint", "nice", TOOLS, "-n", "19", "sh", "-c",
            "exec timeout -k 10 %d %s" % (limit, script)]
        with open(log, "wb") as f:
            child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=f,
                                     stderr=subprocess.STDOUT)
            try:
                return child.wait(timeout=limit + 60)
            except subprocess.TimeoutExpired:
                subprocess.run(["docker", "kill", name], capture_output=True)
                child.wait()
                return -9

    def dump(self):
        path = os.path.join(self.run, "base.dtb")
        if os.path.exists(path):
            os.unlink(path)
        log = os.path.join(self.logs, "dumpdtb.txt")
        code = self.docker("qemu-system-aarch64 " + MACHINE % ",dumpdtb=/data/base.dtb", [], log, 60)
        if code or not os.path.exists(path):
            raise RuntimeError("no device tree from QEMU, see " + log)
        with open(path, "rb") as f:
            return f.read()

    def tree(self, loader, system):
        key = repr((loader, sorted(system.items())))
        with self.lock:
            if key in self.trees:
                return self.trees[key]
            root = fdt.parse(self.base)
            root.props["compatible"] = b"amazon,cannoli\0mediatek,mt8519\0"
            root.props["opendot,synthetic-nand"] = b""
            chosen = root.children["chosen"].props
            chosen["opendot,slot"] = system["slot"].encode() + b"\0"
            chosen["opendot,boot-reason"] = system["reason"].encode() + b"\0"
            chosen["opendot,trial"] = struct.pack(">I", system["trial"])
            chosen["opendot,fail-count"] = struct.pack(">I", system["fail"])
            chosen["opendot,record-seq"] = struct.pack(">I", SEQUENCE)
            chosen["opendot,fit-sha256"] = b"\x42" * 32
            if loader and loader != "unstamped":
                chosen["opendot,uboot-build"] = loader.encode() + b"\0"
            name = "tree-%d.dtb" % len(self.trees)
            with open(os.path.join(self.run, name), "wb") as f:
                f.write(fdt.flatten(root))
            self.trees[key] = name
            return name

    def boot(self, tag, nand, loader, step, system=None, limit=None, clock="", whole=False,
             **settings):
        system = dict(COMMITTED, **(system or {}))
        tree = self.tree(loader, system)
        with self.lock:
            self.count += 1
            name = "flash-%d-%d" % (os.getpid(), self.count)
        path = nand.save(os.path.join(self.run, name))
        settings = dict({"step": step, "log": 1, "bl2": BL2_ARG}, **settings)
        line = KERNEL_LINE + "".join(
            " lab.%s=%s" % (k.replace("_", "-"), v) for k, v in sorted(settings.items()))
        log = os.path.join(self.logs, re.sub(r"[^\w.-]+", "-", tag) + ".txt")
        script = (
            "qemu-system-aarch64 " + MACHINE % ",memory-backend=ram0" +
            " -object memory-backend-file,id=ram0,size=1088M,mem-path=/data/%s,share=on"
            " -serial stdio %s -kernel /Image -initrd /data/init.cpio -dtb /data/%s -append %s"
            % (name, clock, tree, shlex.quote(line)))
        began = time.time()
        code = self.docker(script, ["-v", self.kernel + ":/Image:ro"], log, limit or self.limit)
        with open(log, "rb") as f:
            text = f.read().decode("utf-8", "replace")
        run = Run(code, text, time.time() - began)
        run.log = log
        try:
            logged = {int(op.split()[1]) + N.HEAD for op in run.ops}
            run.stray = []
            if whole or not run.ops:
                found = set(nand.changed(path))
                run.stray = sorted(found - logged) if run.ops else []
                logged |= found
            run.after = nand.after(path, logged)
        finally:
            os.unlink(path)
        return run

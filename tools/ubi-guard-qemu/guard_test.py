import argparse
import concurrent.futures
import os
import zlib
import re
import shlex
import shutil
import struct
import subprocess
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import oracle as O
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
OUT = os.environ.get("GUARD_OUT", os.path.join(REPO, "out", "ubi-guard"))
TOOLS = os.environ.get("GUARD_TOOLS_IMAGE",
                       "sha256:90330e94263f7f3ff9f2ebbf8d4df58430cc487bdd18fb0305890ec03692e43e")
KERNELS = {
    "guarded": os.path.join(OUT, "kernel-guarded/out/arch/arm64/boot/Image"),
    "unguarded": os.path.join(OUT, "kernel-unguarded/out/arch/arm64/boot/Image"),
}
RUN = os.path.join(OUT, "run")
HARD = ["--rm", "--pull=never", "--network", "none", "--cap-drop", "ALL",
        "--security-opt", "no-new-privileges", "--read-only", "--user", "0"]
QEMU_TIMEOUT = int(os.environ.get("GUARD_QEMU_TIMEOUT", "900"))

FORBIDDEN = re.compile(r"Kernel panic|BUG:|WARNING:|Oops|Call trace|Unable to handle|"
                       r"general protection|segfault|rcu:|Internal error|not syncing")
ALLOWED = [re.compile(p) for p in (r"^UBI(-\d+)?( error| warning)?:", r"^ubi:", r"^UBIFS",
                                   r"^START$", r"^ubi\d+( error| warning)?:", r"^reboot: Power down$")]
EXPECTED_CASES = 80
STACK = [re.compile(p) for p in (r"^CPU: \d+ UID: ", r"^Hardware name: ", r"^Workqueue: ", r"^Call trace:",
                                 r"^\s+[A-Za-z_][\w.]*\+0x[0-9a-f]+/0x[0-9a-f]+$")]
DUMP = [re.compile(p) for p in (r"^\t", r"^\(pid \d+\) (start|finish) dumping")]
TS = re.compile(r"^\[\s*\d+\.\d+\]\s*")
OGLINE = re.compile(r"^OG (\S+)(?: (.*))?$")

VALID = {"slot": b"a\0", "trial": b"\0\0\0\0", "reason": b"normal\0"}
PROP = {"slot": "opendot,slot", "trial": "opendot,trial", "reason": "opendot,boot-reason"}
REASONS = ["normal", "trial", "key", "trial-failed", "trial-load-failed", "fallback",
           "fallback-load-failed", "manual", "both-failing", "no-record"]


def dock(args, **kw):
    return subprocess.run(["docker"] + args, **kw)


def newc(entries):
    out = bytearray()
    ino = 1

    def add(name, mode, data=b"", rdev=(0, 0)):
        nonlocal ino
        nm = name.encode() + b"\0"
        hdr = "070701" + "".join("%08x" % v for v in (
            ino, mode, 0, 0, 1, 0, len(data), 0, 0, rdev[0], rdev[1], len(nm), 0))
        out.extend(hdr.encode() + nm)
        out.extend(b"\0" * (-len(out) % 4))
        out.extend(data)
        out.extend(b"\0" * (-len(out) % 4))
        ino += 1

    for name, mode, data, rdev in entries:
        add(name, mode, data, rdev)
    add("TRAILER!!!", 0)
    return bytes(out)


def build_guest():
    b = os.path.join(OUT, "build")
    os.makedirs(b, exist_ok=True)
    for f in ("init", "init.cpio"):
        p = os.path.join(b, f)
        if os.path.exists(p):
            os.unlink(p)
    r = dock(["run"] + HARD[:-2] + ["--user", "0", "--tmpfs", "/tmp", "-v", HERE + ":/src:ro",
             "-v", b + ":/out", "--entrypoint", "aarch64-linux-gnu-gcc", TOOLS, "-static",
             "-Os", "-Wall", "-Wextra", "-Werror", "-o", "/out/init", "/src/guest.c"],
             capture_output=True, text=True)
    if r.returncode:
        sys.exit("guest build failed:\n" + r.stderr)
    data = open(os.path.join(b, "init"), "rb").read()
    cpio = newc([("dev", 0o040755, b"", (0, 0)), ("proc", 0o040755, b"", (0, 0)),
                 ("sys", 0o040755, b"", (0, 0)), ("mnt", 0o040755, b"", (0, 0)),
                 ("tmp", 0o040755, b"", (0, 0)),
                 ("dev/console", 0o020600, b"", (5, 1)), ("init", 0o100755, data, (0, 0))])
    open(os.path.join(b, "init.cpio"), "wb").write(cpio)
    return os.path.join(b, "init.cpio"), data


def props_key(props):
    return tuple(sorted((k, v) for k, v in props.items()))


def merged(props):
    d = dict(VALID)
    d.update(props)
    return d


class Dtbs:
    def __init__(self):
        self.files = {}
        self.dir = os.path.join(RUN, "dtb")

    def want(self, props):
        key = props_key(props)
        if key not in self.files:
            self.files[key] = "d%03d.dtb" % len(self.files)
        return self.files[key]

    def build(self):
        os.makedirs(self.dir, exist_ok=True)
        lines = ["set -eu", "cd /out",
                 "qemu-system-aarch64 -M virt,gic-version=3,dumpdtb=base.dtb -cpu cortex-a55 "
                 "-smp 1 -m 1088M -nodefaults -display none > /dev/null 2>&1",
                 "dtc -q -I dtb -O dtb base.dtb -o packed.dtb"]
        for key, fn in self.files.items():
            lines.append("cp packed.dtb %s" % fn)
            for k, v in key:
                if v is None:
                    continue
                lines.append("fdtput -t bx %s /chosen %s %s" % (
                    fn, PROP[k], " ".join("%02x" % c for c in v)))
        r = dock(["run"] + HARD[:-2] + ["--user", "0", "--tmpfs", "/tmp", "-v", self.dir + ":/out",
                 "--entrypoint", "sh", TOOLS, "-c", "\n".join(lines)],
                 capture_output=True, text=True)
        if r.returncode:
            sys.exit("dtb build failed:\n" + r.stderr)


counter = [0]
clock = threading.Lock()


def run_qemu(ctx, ram, kernel, dtb, cmdline, tag):
    with clock:
        counter[0] += 1
        name = "ogq-%d-%d" % (os.getpid(), counter[0])
    log = os.path.join(RUN, "logs", tag + ".txt")
    os.makedirs(os.path.dirname(log), exist_ok=True)
    qemu = ("exec timeout -k 10 %d qemu-system-aarch64 -M virt,gic-version=3,memory-backend=ram0 "
            "-cpu cortex-a55 -smp 1 -m 1088M "
            "-object memory-backend-file,id=ram0,size=1088M,mem-path=/data/%s,share=on "
            "-nodefaults -no-user-config -no-reboot -nic none -display none -monitor none "
            "-serial stdio -kernel /Image -initrd /init.cpio -dtb /data/dtb/%s -append %s"
            % (QEMU_TIMEOUT, os.path.basename(ram), dtb, shlex.quote(cmdline)))
    args = ["run", "--name", name] + HARD + [
        "--cpus", "1", "--memory", "1800m", "--tmpfs", "/run:size=16m",
        "-v", RUN + ":/data", "-v", KERNELS[kernel] + ":/Image:ro",
        "-v", ctx["cpio"] + ":/init.cpio:ro", "--entrypoint", "nice", TOOLS,
        "-n", "19", "sh", "-c", qemu]
    t0 = time.time()
    with open(log, "wb") as f:
        p = subprocess.Popen(["docker"] + args, stdin=subprocess.DEVNULL, stdout=f,
                             stderr=subprocess.STDOUT)
        try:
            rc = p.wait(timeout=QEMU_TIMEOUT + 60)
        except subprocess.TimeoutExpired:
            dock(["kill", name], capture_output=True)
            p.wait()
            rc = -9
    text = open(log, "rb").read().decode("utf-8", "replace").replace("\r", "")
    return rc, text.split("\n"), time.time() - t0


def parse(lines):
    ids = []
    extra = []
    done = None
    for raw in lines:
        l = TS.sub("", raw)
        if not l:
            continue
        m = OGLINE.match(l)
        if m:
            if m.group(1) == "DONE":
                done = int(m.group(2))
            elif m.group(1) != "START":
                ids.append((m.group(1), m.group(2) or ""))
            continue
        extra.append(l)
    return ids, done, extra


class Result:
    def __init__(self):
        self.fail = []
        self.checks = 0

    def bad(self, msg):
        self.fail.append(msg)


def check_common(res, rc, ids, done, extra, allow_extra=()):
    res.checks += 1
    if rc != 0:
        res.bad("qemu exit %s" % rc)
    res.checks += 1
    if done is None:
        res.bad("no OG DONE line")
    elif done != len(ids):
        res.bad("DONE count %d != %d ids" % (done, len(ids)))
    seen = {}
    for k, v in ids:
        if k in seen:
            res.bad("duplicate id %s" % k)
        seen[k] = v
    for l in extra:
        res.checks += 1
        if any(a.search(l) for a in allow_extra):
            continue
        if FORBIDDEN.search(l):
            res.bad("kernel problem: " + l)
        elif not any(a.search(l) for a in ALLOWED):
            res.bad("unexpected output: " + l)
    return seen


def compare(res, got, exp, ignore=()):
    ign = set(ignore)
    diffs = []
    for k, v in exp.items():
        if k in ign:
            continue
        res.checks += 1
        if k not in got:
            diffs.append((k, "missing", v))
        elif got[k] != v:
            diffs.append((k, got[k], v))
    for k in got:
        if k not in exp and k not in ign:
            res.checks += 1
            diffs.append((k, got[k], "not expected"))
    for k, g, w in diffs[:12]:
        res.bad("%s: got [%s] want [%s]" % (k, g, w))
    if len(diffs) > 12:
        res.bad("... %d more differences" % (len(diffs) - 12))
    return diffs


class Step:
    def __init__(self, kernel, scn, props=None, args=None, loglevel=5, expect=None,
                 allow=(), require=()):
        self.kernel = kernel
        self.scn = scn
        self.props = props
        self.args = args or {}
        self.loglevel = loglevel
        self.expect = expect
        self.allow = allow
        self.require = require


class Chain:
    def __init__(self, name, steps, fresh=False, kind=None):
        self.name = name
        self.steps = steps
        self.fresh = fresh
        self.kind = kind


def cmdline(step):
    a = ["console=ttyAMA0", "loglevel=%d" % step.loglevel, "printk.devkmsg=on", "panic=-1",
         "mem=256M", "synthnand.phys=0x60000000", "og.scn=" + step.scn]
    for k, v in step.args.items():
        a.append("og.%s=%s" % (k, v))
    return " ".join(a)


def prot_for(text):
    w = O.writable(text)
    return ",".join(n for n in O.NAMES if n not in w)


def sweep_step(kernel, props, ro=False, mode=None, loglevel=5):
    p = merged(props)
    text = O.policy_text(p["slot"], p["trial"], p["reason"])
    prot = set(O.NAMES) - O.writable(text)
    m = mode or ("guarded" if kernel == "guarded" else "control")
    if m == "control":
        csv = "-"
        exp, ign = O.sweep_expect("control", set())
    elif kernel == "unguarded":
        csv = ",".join(n for n in O.NAMES if n in prot)
        exp, ign = O.sweep_expect("guarded", prot, text=text)
    else:
        csv = ",".join(n for n in O.NAMES if n in prot)
        exp, ign = O.sweep_expect("guarded", prot, ro=ro, text=text)
    args = {"prot": csv}
    if m != "control":
        args["noup"] = 1
    if m != "control" and "cache" not in prot:
        args["chg"] = "cache"
        args["chglebs"] = len(O.CACHE_ALLOWED)
    if ro:
        args["ro"] = 1
    return Step(kernel, "sweep", p, args, loglevel, (exp, ign)), text


def verify_step(prot_names, props):
    exp = {}
    for i, n in enumerate(O.NAMES):
        exp["vol%d" % i] = "%s %d %d" % (n, O.VOLS[i][1], O.USABLE)
        exp["%s.open" % n] = "OK"
        if n in prot_names:
            exp["%s.digest0" % n] = O.seed_digest(i)
        else:
            exp["%s.digest0" % n] = O.changed_digest(i)
        exp["%s.final" % n] = exp["%s.digest0" % n]
    exp["ro_mode.final"] = "0"
    exp["ro_mode.attach"] = "0"
    exp["attach"] = "OK"
    exp["mtd.ubi0"] = "7"
    exp["volumes_count"] = "17"
    exp["sysfs"] = "ENOENT"
    return Step("unguarded", "verify", props, {}, 5, (exp, ()))


def matrix_chains():
    out = []
    verify_for = {("a", b"\0\0\0\0", "normal"), ("b", b"\0\0\0\0", "normal"),
                  ("a", b"\0\0\0\1", "normal"), ("b", b"\0\0\0\0", "trial-failed"),
                  ("a", b"\0\0\0\0", "trial-load-failed"), ("b", b"\0\0\0\1", "key")}
    for slot in ("a", "b"):
        for trial in (0, 1):
            for reason in REASONS:
                tb = struct.pack(">I", trial)
                props = {"slot": slot.encode() + b"\0", "trial": tb,
                         "reason": reason.encode() + b"\0"}
                st, text = sweep_step("guarded", props)
                steps = [st]
                if (slot, tb, reason) in verify_for:
                    prot = set(O.NAMES) - O.writable(text)
                    steps.append(verify_step(prot, props))
                out.append(Chain("A.%s.t%d.%s" % (slot, trial, reason), steps, kind="A"))
    return out


def malformed_chains():
    cases = [("B.noprops", {"slot": None, "trial": None, "reason": None})]
    for n, v in (("missing", None), ("c", b"c\0"), ("ab", b"ab\0"), ("upper", b"A\0"),
                 ("empty", b""), ("nonul", b"a"), ("twonul", b"a\0\0")):
        cases.append(("B.slot.%s" % n, {"slot": v}))
    for n, v in (("missing", None), ("two", b"\0\0"), ("three", b"\0\0\0"),
                 ("eight", b"\0" * 8), ("be01000000", b"\x01\0\0\0")):
        cases.append(("B.trial.%s" % n, {"trial": v}))
    for n, v in (("missing", None), ("normal2", b"normal2\0"), ("Normal", b"Normal\0"),
                 ("norma", b"norma\0"), ("nonul", b"normal"),
                 ("twostr", b"normal\0trial\0"), ("empty", b"")):
        cases.append(("B.reason.%s" % n, {"reason": v}))
    out = []
    for name, props in cases:
        st, text = sweep_step("guarded", props)
        out.append(Chain(name, [st], kind="B"))
    return out


def userdata_files():
    exp = {}
    for i in range(24):
        n = 1000 + i * 3571
        exp["ubifs.f%d" % i] = "%08x %d" % (O.zlib.crc32(O.fill(n, 200 + i)), n)
    exp["ubifs.d_g"] = "%08x %d" % (O.zlib.crc32(O.fill(20000, 300)), 20000)
    exp["ubifs.x"] = "ENOENT"
    return exp


def base_vol_exp(prot, final_stamp=False):
    exp = {}
    for i, n in enumerate(O.NAMES):
        exp["vol%d" % i] = "%s %d %d" % (n, O.VOLS[i][1], O.USABLE)
        exp["%s.open" % n] = "OK"
        exp["%s.digest0" % n] = O.seed_digest(i)
    exp["attach"] = "OK"
    exp["ro_mode.attach"] = "0"
    exp["mtd.ubi0"] = "7"
    exp["volumes_count"] = "17"
    return exp


SLOT_A_TRIAL1 = {"slot": b"a\0", "trial": b"\0\0\0\1", "reason": b"normal\0"}
SLOT_A_TRIAL1_TEXT = "cache"


def guarded_pre(exp):
    exp["sysfs"] = SLOT_A_TRIAL1_TEXT
    exp["sysfs.mode"] = "0444"
    return exp


def special_chains():
    out = []
    p = SLOT_A_TRIAL1
    st, _ = sweep_step("unguarded", {"slot": b"a\0", "trial": b"\0\0\0\0", "reason": b"normal\0"},
                       mode="control")
    out.append(Chain("N.control_unguarded", [st], kind="N"))
    st, _ = sweep_step("unguarded", {"slot": b"a\0", "trial": b"\0\0\0\0", "reason": b"normal\0"},
                       mode="strict")
    out.append(Chain("N.strict_on_unguarded", [st], kind="NS"))

    tg = [("system_a", 1), ("userdata", 2), ("cache", 3), ("boot_a", 1), ("boot_b", 0),
          ("system_b", 4), ("uboot_a", 1), ("uboot_b", 0), ("tee1", 0), ("tee2", 2),
          ("idme_nand", 0), ("persist", 2), ("misc", 0), ("mcupm_a", 0), ("mcupm_b", 1),
          ("scp_a", 1), ("scp_b", 4)]
    tgt = ",".join("%s:%d:%d" % (n, l, O.leb_peb(O.vi_of(n), l)) for n, l in tg)
    fixed = ",".join(O.FIXED)
    for kernel in ("guarded", "unguarded"):
        exp = base_vol_exp(None)
        if kernel == "guarded":
            guarded_pre(exp)
        else:
            exp["sysfs"] = "ENOENT"
        for n, l in tg:
            c = O.leb_crc(O.vi_of(n), l)
            stays = kernel == "guarded" and n in O.FIXED
            yn, fl = ("no", "none") if stays else ("yes", "some")
            exp["scrub.%s" % n] = ("moved=%s newpeb_differs=%s crc_before=%s crc_after=%s "
                                   "ro_mode=0 upd=0 flash=%s busy=no" % (yn, yn, c, c, fl))
            exp["speb.%s" % n] = "res=OK moved=%s flash=%s crc=same" % (yn, fl)
        args = {"tgt": tgt, "prot": fixed if kernel == "guarded" else "-"}
        out.append(Chain("D.scrub.%s" % kernel, [Step(kernel, "scrub", p, args, 5, (exp, ()))],
                         kind="D"))

    committed = {"slot": b"a\0", "trial": b"\0\0\0\0", "reason": b"normal\0"}
    for kernel in ("guarded", "unguarded"):
        exp = base_vol_exp(None)
        exp["sysfs"] = "ENOENT"
        if kernel == "guarded":
            exp["sysfs"] = "cache boot_b system_b"
            exp["sysfs.mode"] = "0444"
        exp["layout.update"] = "EPERM" if kernel == "guarded" else "OK"
        for l in (0, 1):
            exp["layout.speb%d" % l] = "res=OK " + (
                "moved=no flash=none" if kernel == "guarded" else "moved=yes flash=some")
        args = {"lpeb0": O.layout_peb(0), "lpeb1": O.layout_peb(1)}
        out.append(Chain("D.layout.%s" % kernel, [Step(kernel, "layout", committed, args, 5, (exp, ()))],
                         kind="D"))

    for name, nth in (("set", 2), ("clear", 4)):
        e1 = base_vol_exp(None)
        e1["sysfs"] = "ENOENT"
        e1["table.arm"] = "OK"
        e1["table.update"] = "~EIO|EROFS"
        e1["ro_mode.final"] = "1"
        s1 = Step("unguarded", "table", committed, {"table": "cut%d" % nth}, 5, (e1, ()),
                  allow=STACK, require=(r"^ubi0 (error|warning): .*(-5|failed)",))
        e2 = {"sysfs": "cache boot_b system_b", "sysfs.mode": "0444", "reg.ro": "OK",
              "mtd.ubi0": "7", "attach": "EROFS", "table.written": "0"}
        s2 = Step("guarded", "table", committed, {"table": "ro"}, 5, (e2, ()), allow=STACK,
                  require=(r"^ubi0 warning: .*volume table copy #2 is corrupted",))
        e3 = base_vol_exp(None)
        e3["sysfs"] = "cache boot_b system_b"
        e3["sysfs.mode"] = "0444"
        bi = O.vi_of("boot_b")
        e3["boot_b.digest0"] = "EBADF" if nth == 2 else O.updated_digest(bi)
        e3["table.repair"] = "yes"
        e3["table.marker"] = "1" if nth == 2 else "0"
        e3["table.update"] = "EPERM"
        e3["table.update0"] = "EPERM"
        e3["table.rewritten"] = "no"
        e3["table.marker.after"] = "1 0" if nth == 2 else "0 0"
        e3["table.change"] = "OK ok"
        e3["table.record"] = "OK ok"
        e3["ro_mode.final"] = "0"
        s3 = Step("guarded", "table", committed, {"table": "fix"}, 5, (e3, ()),
                  require=(r"^ubi0 warning: .*volume table copy #2 is corrupted",))
        out.append(Chain("D.table.%s" % name, [s1, s2, s3], kind="Dtable"))

    for kernel in ("guarded", "unguarded"):
        exp = base_vol_exp(None)
        if kernel == "guarded":
            guarded_pre(exp)
        else:
            exp["sysfs"] = "ENOENT"
        exp["wl.moved"] = "yes"
        exp["wl.fixed_moved"] = "no" if kernel == "guarded" else "yes"
        exp["wl.enough"] = "yes"
        exp["wl.ro_mode"] = "0"
        for i, n in enumerate(O.NAMES):
            if n != "cache":
                exp["wl.%s" % n] = O.seed_digest(i)
        out.append(Chain("D.wear_leveling.%s" % kernel,
                         [Step(kernel, "wl", p, {"prot": "-", "fixed": fixed}, 5, (exp, ()))],
                         kind="D"))

    for cl, torn in (("vid", "part"), ("data", "part"), ("erase", "part"), ("vid", "full")):
        old, new = O.padded(4096, 55), O.padded(4096, 77)
        e1 = guarded_pre(base_vol_exp(None))
        e1["cut.first"] = "OK"
        e1["cut.before"] = "%08x" % zlib.crc32(old)
        e1["cut.arm"] = "OK"
        e1["cut.res"] = "OK" if cl == "erase" else "~EIO|EROFS"
        st1 = Step("guarded", "cut", p, {"cut": "%s:%s" % (cl, torn)}, 5, (e1, ()),
                  allow=STACK, require=(r"^ubi0 (error|warning): .*(-5|failed)",))
        e2 = guarded_pre(base_vol_exp(None))
        for i, n in enumerate(O.NAMES):
            e2["%s.final" % n] = O.seed_digest(i)
        e2["cut.rewrite"] = "OK ok"
        kept = new if cl == "erase" else old
        e2["cut.leb1"] = "%08x" % zlib.crc32(kept)
        e2["cache.final"] = e2["cache.digest0"] = O.cache_digest({1: kept})
        e2["ro_mode.final"] = "0"
        st2 = Step("guarded", "cutverify", p, {}, 5, (e2, ()), allow=STACK)
        out.append(Chain("D.cut.%s.%s" % (cl, torn), [st1, st2], kind="Dcut"))
    return out


def ro_equivalence(oracle_expect):
    exp, ign = oracle_expect
    opkeys = tuple(n + "." + o for n in ("boot_b", "system_b")
                   for o in O.OPS + ["stamp", "final", "after"])

    def derive(prev):
        e = dict(exp)
        for k in opkeys:
            if k in prev and k in e:
                bad = "flash=" in e[k] and "flash=0" not in prev[k]
                e[k] = "flash=0 required" if bad else prev[k]
        return e, ign

    return derive


def late_chains():
    out = []
    p = SLOT_A_TRIAL1
    ud = userdata_files()
    for cut in (False, True):
        e1 = base_vol_exp(None)
        e1["sysfs"] = "ENOENT"
        e1["ubifs.unmap"] = "OK"
        e1["ubifs.mount"] = "OK"
        e1["ubifs.d_g.write"] = "OK"
        e1["ubifs.x.write"] = "OK"
        e1["ubifs.x.unlink"] = "OK"
        if cut:
            e1["ubifs.arm"] = "OK"
        s1 = Step("unguarded", "ubifs1cut" if cut else "ubifs1", p, {}, 5, (e1, ()),
                  allow=STACK + DUMP if cut else ())
        e2 = guarded_pre(base_vol_exp(None))
        e2.update(ud)
        e2["userdata.digest0"] = "@userdata.final"
        e2["userdata.final"] = "@userdata.digest0"
        e2["ubifs.ro_mount"] = "OK"
        e2["ubifs.recovery"] = "yes"
        e2["ubifs.ro_mount.flash"] = "0"
        e2["ubifs.ro_write"] = "EROFS"
        e2["ubifs.umount"] = "OK"
        e2["ubifs.umount.flash"] = "0"
        e2["ubifs.rw_mount"] = "EPERM"
        e2["ubifs.rw_mount.flash"] = "0"
        e2["ubifs.rw_mount.ro_mode"] = "0"
        e2["ubifs.ro_mount2"] = "OK"
        e2["ubifs.f5.again"] = ud["ubifs.f5"]
        e2["ubifs.umount2"] = "OK"
        e2["ubifs.ro_mount2.flash"] = "0"
        s2 = Step("guarded", "ubifs2", p, {}, 5, (e2, ()), allow=STACK,
                  require=(r"^UBIFS error \(ubi0:\d+ pid \d+\): ubifs_leb_unmap: unmap LEB \d+ failed, error -1$",))
        out.append(Chain("E.ubifs.%s" % ("cut" if cut else "dirty"), [s1, s2], kind="E"))

    pa = {"slot": b"a\0", "trial": b"\0\0\0\0", "reason": b"normal\0"}
    exp = {"sysfs": "cache boot_b system_b", "sysfs.mode": "0444"}
    exp.update(base_vol_exp(None))
    blk = ["system_a", "userdata", "system_b"]
    for n in blk:
        i = O.vi_of(n)
        c = "%08x" % O.zlib.crc32(O.pattern(i, 0, 1))
        exp["blk.%s.create" % n] = "OK"
        exp["blk.%s.read" % n] = "OK same"
        exp["blk.%s.crc" % n] = c
        exp["blk.%s.rdwr" % n] = "EROFS"
        exp["blk.%s.wronly" % n] = "EROFS"
        exp["blk.%s.flash" % n] = "0"
        exp["blk.%s.remove" % n] = "OK"
    out.append(Chain("H.ubiblock", [Step("guarded", "blk", pa, {"blk": ",".join(blk)}, 5,
                                         (exp, ()))], kind="H"))

    st0, _ = sweep_step("unguarded", pa, ro=True, mode="guarded")
    st0.args["skipup"] = 1
    st, _ = sweep_step("guarded", pa, ro=True)
    st0.expect = None
    st.expect = ro_equivalence(st.expect)
    out.append(Chain("F.ro_partition", [st0, st], kind="F"))

    eg = {"sysfs": "cache boot_b system_b", "attach": "EPERM", "flash": "0"}
    out.append(Chain("G.empty_guarded", [Step("guarded", "empty", pa, {}, 5, (eg, ()))],
                     fresh=True, kind="G"))
    eu = {"sysfs": "ENOENT", "attach": "OK", "ro_mode": "0", "volumes_count": "0"}
    out.append(Chain("G.empty_unguarded", [Step("unguarded", "empty", pa, {}, 5,
                                                (eu, ("flash",)),
                                                require=(r"^OG flash [1-9][0-9]*$",))],
                     fresh=True, kind="G"))
    return out


def run_chain(ctx, chain, seed):
    res = Result()
    ram = os.path.join(RUN, chain.name + ".ram")
    if os.path.exists(ram):
        os.unlink(ram)
    if chain.fresh:
        subprocess.run(["truncate", "-s", "1088M", ram], check=True)
    else:
        subprocess.run(["cp", "--sparse=always", seed, ram], check=True)
    t0 = time.time()
    notes = []
    prev = {}
    for n, step in enumerate(chain.steps):
        dtb = ctx["dtbmap"][props_key(step.props or {})]
        tag = "%s.%d.%s" % (chain.name, n, step.scn)
        rc, lines, dt = run_qemu(ctx, ram, step.kernel, dtb, cmdline(step), tag)
        ids, done, extra = parse(lines)
        got = check_common(res, rc, ids, done, extra, step.allow)
        for rq in step.require:
            res.checks += 1
            if not any(re.search(rq, TS.sub("", l)) for l in lines):
                res.bad("required line missing: " + rq)
        if callable(step.expect):
            step.expect = step.expect(prev)
        prev = got
        if step.expect is not None:
            exp, ign = step.expect
            exp = {k: resolve(v, got.get(k), got) for k, v in exp.items()}
            if chain.kind == "NS":
                strict_check(res, got, exp, ign)
            else:
                compare(res, got, exp, ign)
        notes.append("%.0fs" % dt)
    return res, time.time() - t0, notes


def resolve(v, g, got):
    if v.startswith("@"):
        return got.get(v[1:], "missing ref")
    if v.startswith("~"):
        alts = v[1:].split("|")
        return g if g in alts else v
    return v


def strict_check(res, got, exp, ign):
    n = 0
    for k, v in exp.items():
        if v.startswith("res=EPERM") or k in ("mtd.ubi0.rdwr", "mtd.ubi0.wronly", "sysfs"):
            res.checks += 1
            n += 1
            if got.get(k) == v:
                res.bad("guarded expectation met on unguarded kernel: %s=%s" % (k, v))
    res.checks += 1
    if n < 90:
        res.bad("negative control covers only %d guarded-only expectations" % n)


def format_seed(ctx):
    ram = os.path.join(RUN, "seed.ram")
    if os.path.exists(ram):
        os.unlink(ram)
    subprocess.run(["truncate", "-s", "1088M", ram], check=True)
    step = Step("unguarded", "format", {}, {}, 5)
    rc, lines, dt = run_qemu(ctx, ram, "unguarded", ctx["dtbmap"][props_key({})], cmdline(step),
                             "seed")
    ids, done, extra = parse(lines)
    res = Result()
    got = check_common(res, rc, ids, done, extra)
    compare(res, got, {"format": "OK"})
    return res, dt, ram


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-j", "--jobs", type=int, default=3)
    ap.add_argument("--only", default="")
    ap.add_argument("--list", action="store_true")
    a = ap.parse_args()
    t_start = time.time()
    chains = []
    chains += matrix_chains() + malformed_chains() + special_chains() + late_chains()
    if not a.only and len(chains) != EXPECTED_CASES:
        sys.exit("expected %d cases, built %d" % (EXPECTED_CASES, len(chains)))
    if a.only:
        rx = re.compile(a.only)
        chains = [c for c in chains if rx.search(c.name)]
    if a.list:
        for c in chains:
            print(c.name, len(c.steps))
        return 0
    for k, v in KERNELS.items():
        if not os.path.exists(v):
            sys.exit("missing kernel image %s; run build-kernel.sh" % v)
    if os.path.isdir(RUN):
        shutil.rmtree(RUN)
    os.makedirs(RUN)
    cpio, _ = build_guest()
    dt = Dtbs()
    dt.want({})
    for c in chains:
        for s in c.steps:
            dt.want(s.props or {})
    dt.build()
    ctx = {"cpio": cpio, "dtbs": dt, "dtbmap": dict(dt.files)}
    res, secs, seed = format_seed(ctx)
    print("%s seed (%d checks, %.0fs)" % ("PASS" if not res.fail else "FAIL", res.checks, secs),
          flush=True)
    for m in res.fail:
        print("    " + m)
    total = res.checks
    failed = 0 if not res.fail else 1
    ran = 1
    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as ex:
        futs = {ex.submit(run_chain, ctx, c, seed): c for c in chains}
        for f in concurrent.futures.as_completed(futs):
            c = futs[f]
            r, secs, notes = f.result()
            ran += 1
            total += r.checks
            failed += 1 if r.fail else 0
            print("%s %s (%d boots, %d checks, %.0fs)" % (
                "PASS" if not r.fail else "FAIL", c.name, len(c.steps), r.checks, secs),
                flush=True)
            for m in r.fail:
                print("    " + m, flush=True)
    status = "PASS" if not failed and ran == len(chains) + 1 else "FAIL"
    if a.only:
        status += "-PARTIAL" if status == "PASS" else ""
    print("RESULT %s cases=%d failed=%d checks=%d time=%.0fs" % (
        status, ran, failed, total, time.time() - t_start))
    return 0 if status.startswith("PASS") else 1


if __name__ == "__main__":
    sys.exit(main())

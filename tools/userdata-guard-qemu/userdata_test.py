import argparse
import concurrent.futures
import os
import random
import re
import shutil
import subprocess
import sys
import time
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
GUARD = os.path.join(HERE, "..", "ubi-guard-qemu")
sys.path.insert(0, os.path.abspath(GUARD))

import guard_test as G
import oracle as O

OUT = os.environ.get("USERDATA_OUT", os.path.join(G.REPO, "out", "userdata-guard"))
HELPER = os.environ.get("USERDATA_HELPER", os.path.join(
    G.REPO, "out/cargo-datastore/aarch64-unknown-linux-musl/release/opendot-data-save"))
G.OUT = OUT
G.RUN = os.path.join(OUT, "run")
G.KERNELS = {v: os.path.join(OUT, "kernel-%s/out/arch/arm64/boot/Image" % v)
             for v in ("userdata", "unguarded")}
G.ALLOWED = G.ALLOWED + [re.compile(r"^reboot: Restarting system")]
O.CACHE_ALLOWED = ("ebch", "ebch1", "ebch2")

NOISE = G.STACK + G.DUMP + [re.compile(r"^Not a node, first 24 bytes:$"),
                            re.compile(r"^[0-9a-f]{8}: ([0-9a-f]{2} ){24}"),
                            re.compile(r"^LEB \d+ has \d+ nodes ending at \d+$"),
                            re.compile(r"^Dumping node at LEB \d+:\d+ len \d+$"),
                            re.compile(r"^hrtimer: interrupt took \d+ ns$")]
EXPECTED_CASES = 104
CUT_CHAINS = 12
CUT_BOOTS = 20
PARITY_CHAINS = 4
PARITY_ROUNDS = 10
COMMITTED = {"slot": b"a\0", "trial": b"\0\0\0\0", "reason": b"normal\0"}
TRIAL = {"slot": b"a\0", "trial": b"\0\0\0\1", "reason": b"normal\0"}
FALLBACK = {"slot": b"b\0", "trial": b"\0\0\0\0", "reason": b"fallback\0"}
KEEP = "%08x %d" % (zlib.crc32(O.fill(20000, 400)), 20000)
FIXED = ",".join(O.FIXED)
UD = O.vi_of("userdata")
DISCARDS = ("ebunmap", "eber")


def guard_text(props):
    p = G.merged(props)
    text = O.policy_text(p["slot"], p["trial"], p["reason"])
    return text + " userdata" if "boot_" in text else text


def discarded(lebs=None):
    crc = 0
    for leb in O.sample(O.VOLS[UD][1]):
        gone = lebs is None or leb in lebs
        crc = zlib.crc32(b"\xff" * O.USABLE if gone else O.seed_leb(UD, leb), crc)
    return "%08x" % crc


def discards(props):
    return guard_text(props).endswith(" userdata")


def opted(exp, props):
    e = dict(exp)
    if e.get("sysfs", "ENOENT") != "ENOENT":
        e["sysfs"] = guard_text(props)
    for op in O.OPS:
        k = "userdata." + op
        if k not in e:
            continue
        res = e[k].split()[0]
        if op not in DISCARDS:
            e[k] = "res=EPERM%s flash=0 upd=0 corrupt=0 digest=same" % (
                " prop=OK" if op == "directwrite" else "")
        elif discards(props):
            res = "res=OK" if res == "res=EPERM" else res
            e[k] = "%s rb=%s upd=0 corrupt=0" % (res, "ok" if res == "res=OK" else "skip")
            if res == "res=OK":
                e["userdata.final"] = e["userdata.after"] = discarded({0})
    return e


def without_leb0(exp):
    e = dict(exp)
    for part in ("digest0", "final", "after"):
        k = "userdata." + part
        if e.get(k) == O.seed_digest(UD):
            e[k] = discarded({0})
    return e


def opted_step(st, gone):
    guarded = st.kernel == "guarded"
    if st.expect is None or not (guarded or gone):
        return st

    def adapt(pair):
        x, ign = pair
        if gone:
            x = without_leb0(x)
        return (opted(x, st.props) if guarded else x), ign

    e = st.expect
    new = (lambda prev, inner=e: adapt(inner(prev))) if callable(e) else adapt(e)
    args = st.args
    if guarded and discards(st.props):
        args = dict(args, disc="userdata")
    return G.Step("userdata" if guarded else st.kernel, st.scn, st.props, args, st.loglevel, new,
                  st.allow, st.require)


def inherited_chains():
    out = []
    for c in G.matrix_chains() + G.malformed_chains() + G.special_chains() + G.late_chains():
        if not any(s.kernel == "guarded" for s in c.steps):
            continue
        steps = []
        gone = False
        for s in c.steps:
            steps.append(opted_step(s, gone))
            gone = gone or (s.kernel == "guarded" and s.scn == "sweep" and discards(s.props)
                            and not s.args.get("ro"))
        out.append(G.Chain("G." + c.name, steps, fresh=c.fresh, kind=c.kind))
    return out


def pre(props, digest="@userdata.digest0"):
    e = opted(dict(G.base_vol_exp(None), sysfs="x"), props)
    e["sysfs.mode"] = "0444"
    e["userdata.digest0"] = digest
    return e


def finals(*skip):
    return {"%s.final" % n: O.seed_digest(i) for i, n in enumerate(O.NAMES) if n not in skip}


def devops():
    e, _ = O.sweep_expect("guarded", set(O.NAMES), text="none")
    return {k: v for k, v in e.items() if k.startswith("dev.") and k != "dev.flash"}


def step(scn, props, exp, args=None, ignore=(), require=(), allow=NOISE):
    return G.Step("userdata", scn, props, args or {}, 5, (exp, ignore), allow, require)


OPENED = {"mount.ro": "OK", "mount.rw": "OK", "prepare": "0"}


def rw_step():
    e = pre(COMMITTED)
    e.update(OPENED)
    e.update(devops())
    e.update(finals("userdata", "boot_b"))
    e.update({"layout.copies": "2", "keep.first": KEEP, "keep.last": KEEP, "save": "0",
              "save.unknown": "2", "save.empty": "2", "files": "ok", "churn": "OK",
              "live.mtd7": "EACCES", "stored.args": "20", "stored.ca": "20",
              "layout.same": "yes", "log.layout": "0", "log.fixed": "0", "log.userdata": "many",
              "log.moved": "enough", "log.lost": "0", "update.boot_b": "EPERM",
              "control.log": "nothing", "control.digest": "same", "change.boot_b": "OK",
              "stop": "OK",
              "save.stopped": "3", "umount": "OK", "ro_mode": "0"})
    for n in ("uboot_a", "uboot_b", "boot_a", "system_a", "tee1", "tee2", "misc", "persist",
              "idme_nand", "userdata"):
        e["live." + n] = "refused"
    return step("udrw", COMMITTED, e, {"mb": 400, "moved": 20, "fixed": FIXED},
                ("churn.mib", "layout.digest", "log.counts", "dev.flash"))


def after_step(args, ca):
    e = pre(COMMITTED)
    e["boot_b.digest0"] = "@boot_b.digest0"
    e.update(OPENED)
    e.update(finals("userdata", "boot_b"))
    e.update({"keep.first": KEEP, "stored.args": args, "stored.ca": ca, "save": "0",
              "stored.new": "500", "change.boot_b": "OK", "umount": "OK", "ro_mode": "0"})
    return step("udafter", COMMITTED, e)


def refused_step(props):
    e = pre(props)
    e.update(finals("userdata"))
    e.update({"userdata.final": "@userdata.digest0", "mount.ro": "OK", "keep.first": KEEP,
              "save": "3", "remount.rw": "EPERM", "keep.second": KEEP, "umount": "OK",
              "mount.rw": "EPERM", "mount.again": "OK", "keep.last": KEEP, "umount.again": "OK",
              "flash": "0", "layout.same": "yes", "ro_mode": "0"})
    return step("udrefused", props, e)


def roopen_step(props):
    e = pre(props, O.seed_digest(UD))
    for n in O.NAMES:
        e[n + ".roopen"] = "EROFS EROFS EROFS %s EROFS EBADF" % ("EPERM" if n == "userdata" else "EROFS")
        e[n + ".final"] = O.seed_digest(O.vi_of(n))
    e["flash"] = "0"
    return step("udroopen", props, e, allow=())


def wipe_step(props):
    e = pre(props)
    e.update(finals("userdata"))
    e.update({"mount.ro": "OK", "keep.first": KEEP, "umount.again": "OK", "ro_mode": "0"})
    if discards(props):
        e.update({"wipe": "OK", "wipe.flash": "written", "userdata.wiped": discarded(),
                  "mount.rw": "OK", "keep.write": "OK", "umount": "OK"})
    else:
        e.update({"wipe": "EPERM", "wipe.flash": "0", "userdata.wiped": "@userdata.digest0"})
    return step("udwipe", props, e)


def empty_step(digest, error):
    e = pre(COMMITTED, digest)
    e.update(finals("userdata"))
    e.update({"mount.ro": error, "flash": "0"})
    return step("udempty", COMMITTED, e)


def blank_step():
    return G.Step("unguarded", "udblank", {}, {}, 5, None)


def write_error_steps(hard):
    e = pre(COMMITTED)
    e.update(OPENED)
    e.update({"save": "0", "arm": "OK", "fired": "yes", "umount": "OK",
              "save.error": "failed" if hard else "saved", "ro_mode": "1" if hard else "0",
              "save.next": "failed" if hard else "saved",
              "change.boot_b": "EROFS" if hard else "OK"})
    first = step("udwerr", COMMITTED, e, {"hard": hard})
    return [first, after_step("1" if hard else "3", "1" if hard else "2")]


def full_steps():
    e = pre(COMMITTED)
    e.update(OPENED)
    e.update(finals("userdata", "boot_b"))
    e.update({"save": "0", "fill.first": "OK", "floor.save": "3", "floor.stored": "1",
              "fill.last": "ENOSPC", "full.save": "3", "full.stored": "1", "change.boot_b": "OK",
              "umount": "OK", "ro_mode": "0"})
    f = pre(COMMITTED)
    f["boot_b.digest0"] = "@boot_b.digest0"
    f.update(OPENED)
    f.update({"keep.first": KEEP, "stored.args": "1", "stored.ca": "1", "full.save": "3",
              "save": "0", "stored.new": "3", "umount": "OK"})
    return [step("udfull", COMMITTED, e), step("udfullafter", COMMITTED, f)]


def kill_step(seed):
    e = pre(COMMITTED)
    e.update(OPENED)
    e.update({"kill.bad": "0", "kill.both": "yes", "save": "0", "stored.args": "1000",
              "stored.ca": "1000", "entries": "2", "umount": "OK"})
    return step("udkill", COMMITTED, e, {"rounds": 100, "seed": seed}, ("kill.counts",))


def negative_step():
    e = {"live." + n: "ALLOWED" for n in ("uboot_a", "uboot_b", "boot_a", "system_a", "tee1", "tee2",
                                          "misc", "persist", "idme_nand")}
    e.update({"dev." + k: "res=OK" for k in ("mkvol", "rsvol.cache", "rnvol.cache", "rnvol.swap",
                                             "rnvol.misc", "rmvol.cache", "rmvol.misc")})
    e.update({"save": "0", "live.userdata": "refused", "live.mtd7": "OPENED", "layout.same": "no",
              "update.boot_b": "OK", "control.log": "layout written", "control.digest": "changed",
              "change.boot_b": "OK"})
    return G.Step("unguarded", "udrw", COMMITTED, {"mb": 32, "fixed": FIXED}, 5, (e, ()), NOISE)


def run_negative(ctx, chain, ram):
    res = G.Result()
    t0 = time.time()
    st = chain.steps[0]
    rc, lines, _ = G.run_qemu(ctx, ram, st.kernel, ctx["dtbmap"][G.props_key(st.props)],
                              G.cmdline(st), chain.name)
    ids, done, extra = G.parse(lines)
    got = G.check_common(res, rc, ids, done, extra, st.allow)
    for k, v in st.expect[0].items():
        res.checks += 1
        if not re.fullmatch(r"ALLOWED op \d+ OK" if v == "ALLOWED" else re.escape(v), got.get(k, "missing")):
            res.bad("%s: got [%s] want [%s]" % (k, got.get(k), v))
    return res, time.time() - t0


def cut_steps(number):
    rng = random.Random(7000 + number)
    out = []
    for i in range(CUT_BOOTS):
        late = rng.random() < 0.7
        out.append(G.Step("userdata", "udcut", COMMITTED, {
            "torn": rng.choice(("none", "part", "full")),
            "nth": rng.randint(1, 600) if late else rng.randint(1, 40), "late": int(late)}))
    e = pre(COMMITTED)
    e.update(OPENED)
    e.update(finals("userdata"))
    e.update({"keep.first": KEEP, "saves": "4", "stored.same": "yes", "entries": "2",
              "umount": "OK", "ro_mode": "0"})
    out.append(step("udcut", COMMITTED, e, {"last": 1}, ("layout.digest", "cut.args", "cut.ca")))
    return out


def parity_steps(number):
    rng = random.Random(9000 + number)
    out = []
    for i in range(PARITY_ROUNDS):
        out.append(G.Step("userdata", "udcut", COMMITTED, {
            "torn": "parity", "nth": rng.randint(1, 600), "late": 1}))
        out.append(G.Step("userdata", "udcut", COMMITTED, {"last": 1}))
    return out


def own_chains():
    out = [G.Chain("R.committed", [rw_step(), after_step("20", "20")], kind="ubifs"),
           G.Chain("N.unguarded", [negative_step()], kind="negative"),
           G.Chain("R.trial", [refused_step(TRIAL)], kind="ubifs"),
           G.Chain("R.fallback", [refused_step(FALLBACK)], kind="ubifs"),
           G.Chain("R.readonly_descriptors", [roopen_step(COMMITTED)], kind="plain"),
           G.Chain("R.foreign_content", [empty_step(O.seed_digest(UD), "EINVAL")], kind="plain"),
           G.Chain("R.empty_volume", [blank_step(), empty_step("@userdata.digest0", "EROFS")],
                   kind="plain"),
           G.Chain("R.wipe.committed", [wipe_step(COMMITTED)], kind="ubifs"),
           G.Chain("R.wipe.trial", [wipe_step(TRIAL)], kind="ubifs"),
           G.Chain("W.error.once", write_error_steps(0), kind="ubifs"),
           G.Chain("W.error.lasting", write_error_steps(1), kind="ubifs"),
           G.Chain("W.full", full_steps(), kind="ubifs"),
           G.Chain("K.killed.1", [kill_step(11)], kind="ubifs"),
           G.Chain("K.killed.2", [kill_step(29)], kind="ubifs")]
    for n in range(CUT_CHAINS):
        out.append(G.Chain("P.cut.%02d" % n, cut_steps(n), kind="cut"))
    for n in range(PARITY_CHAINS):
        out.append(G.Chain("P.parity.%02d" % n, parity_steps(n), kind="parity"))
    return out


CUT = re.compile(r"^found=(\d+) ack=(\d+) tried=(\d+) ok$")


def check_cut(res, ids, extra, rc, state):
    got = dict(ids)
    res.checks += 8
    if rc != 0:
        res.bad("qemu exit %s" % rc)
    for k, want in (("attach", "OK"), ("mount.ro", "OK"), ("keep.first", KEEP), ("arm", "OK")):
        if got.get(k) != want:
            res.bad("%s: got [%s] want [%s]" % (k, got.get(k), want))
    for k, want in (("mount.rw", "OK"), ("prepare", "0")):
        if got.get(k, want) != want:
            res.bad("%s: got [%s] want [%s]" % (k, got[k], want))
    for k in ("cut.args", "cut.ca"):
        if not CUT.match(got.get(k, "")):
            res.bad("%s: %s" % (k, got.get(k)))
    for k in ("save.failed", "state", "saves"):
        if k in got:
            res.bad("the cut did not happen: %s %s" % (k, got[k]))
    check_layout(res, got, state)
    for l in extra:
        if G.FORBIDDEN.search(l) and not any(a.search(l) for a in NOISE):
            res.bad("kernel problem: " + l)
    state["boots"] = state.get("boots", 0) + 1
    if "mount.rw" not in got:
        state["remount"] = state.get("remount", 0) + 1
    for k in ("cut.args", "cut.ca"):
        m = CUT.match(got.get(k, ""))
        if m and int(m.group(1)) > int(m.group(2)):
            state["ahead"] = state.get("ahead", 0) + 1


def check_layout(res, got, state):
    res.checks += 1
    d = got.get("layout.digest", "missing")
    if not d.endswith("copies=2") or state.setdefault("layout", d) != d:
        res.bad("volume table: got [%s] want [%s]" % (d, state["layout"]))


def run_cuts(ctx, chain, ram):
    res = G.Result()
    state = {}
    t0 = time.time()
    for n, st in enumerate(chain.steps):
        dtb = ctx["dtbmap"][G.props_key(st.props)]
        rc, lines, _ = G.run_qemu(ctx, ram, st.kernel, dtb, G.cmdline(st),
                                  "%s.%02d" % (chain.name, n))
        ids, done, extra = G.parse(lines)
        if st.expect is None:
            check_cut(res, ids, extra, rc, state)
        else:
            got = G.check_common(res, rc, ids, done, extra, st.allow)
            exp, ign = st.expect
            G.compare(res, got, {k: G.resolve(v, got.get(k), got) for k, v in exp.items()}, ign)
            check_layout(res, got, state)
            for k in ("cut.args", "cut.ca"):
                res.checks += 1
                if not CUT.match(got.get(k, "")):
                    res.bad("%s: %s" % (k, got.get(k)))
    ctx["cuts"].append(state)
    return res, time.time() - t0


def check_parity(res, ids, state):
    got = dict(ids)
    res.checks += 4
    if got.get("attach") != "OK" or got.get("ro_mode") != "0":
        res.bad("ubi0 is not usable: attach %s ro_mode %s" % (got.get("attach"), got.get("ro_mode")))
    check_layout(res, got, state)
    for k, v in finals("userdata").items():
        res.checks += 1
        if got.get(k) != v:
            res.bad("%s: got [%s] want [%s]" % (k, got.get(k), v))
    state["parity"] = state.get("parity", 0) + 1
    if got.get("mount.ro") == "EBADMSG":
        state["unmountable"] = state.get("unmountable", 0) + 1
        return
    for k, want in (("mount.ro", "OK"), ("keep.first", KEEP), ("saves", "4"), ("stored.same", "yes")):
        res.checks += 1
        if got.get(k) != want:
            res.bad("%s: got [%s] want [%s]" % (k, got.get(k), want))
    for k in ("cut.args", "cut.ca"):
        if not CUT.match(got.get(k, "")):
            res.bad("%s: %s" % (k, got.get(k)))


def run_parity(ctx, chain, ram):
    res = G.Result()
    state = {}
    t0 = time.time()
    for n, st in enumerate(chain.steps):
        if n % 2 == 0:
            subprocess.run(["cp", "--sparse=always", ctx["ubifs"], ram], check=True)
        dtb = ctx["dtbmap"][G.props_key(st.props)]
        rc, lines, _ = G.run_qemu(ctx, ram, st.kernel, dtb, G.cmdline(st),
                                  "%s.%02d" % (chain.name, n))
        ids, done, extra = G.parse(lines)
        if n % 2 == 0:
            check_cut(res, ids, extra, rc, {})
        else:
            check_parity(res, ids, state)
    ctx["cuts"].append(state)
    return res, time.time() - t0


def run_one(ctx, chain):
    seed = ctx["plain"] if chain.kind != "ubifs" else ctx["ubifs"]
    special = {"cut": run_cuts, "parity": run_parity, "negative": run_negative}
    if chain.kind in special:
        ram = os.path.join(G.RUN, chain.name + ".ram")
        subprocess.run(["cp", "--sparse=always", ctx["ubifs"], ram], check=True)
        res, secs = special[chain.kind](ctx, chain, ram)
    else:
        res, secs, _ = G.run_chain(ctx, chain, seed)
        ram = os.path.join(G.RUN, chain.name + ".ram")
    if not res.fail and not ctx["keep"]:
        os.unlink(ram)
    return res, secs


def build_guest():
    b = os.path.join(OUT, "build")
    os.makedirs(b, exist_ok=True)
    r = G.dock(["run"] + G.HARD + ["--tmpfs", "/tmp", "-v", os.path.join(G.REPO, "tools") + ":/src:ro",
                "-v", b + ":/out", "--entrypoint", "aarch64-linux-gnu-gcc", G.TOOLS, "-static",
                "-Os", "-Wall", "-Wextra", "-Werror", "-o", "/out/init",
                "/src/userdata-guard-qemu/guest.c"], capture_output=True, text=True)
    if r.returncode:
        sys.exit("guest build failed:\n" + r.stderr)
    init = open(os.path.join(b, "init"), "rb").read()
    helper = open(HELPER, "rb").read()
    dirs = [(d, 0o040755, b"", (0, 0)) for d in ("dev", "proc", "sys", "mnt", "tmp", "run", "data",
                                                 "bin")]
    cpio = os.path.join(b, "init.cpio")
    with open(cpio, "wb") as f:
        f.write(G.newc(dirs + [("dev/console", 0o020600, b"", (5, 1)),
                               ("bin/opendot-data-save", 0o100755, helper, (0, 0)),
                               ("init", 0o100755, init, (0, 0))]))
    return cpio


def ubifs_seed(ctx, plain):
    ram = os.path.join(G.RUN, "ubifs.ram")
    subprocess.run(["cp", "--sparse=always", plain, ram], check=True)
    st = G.Step("unguarded", "udformat", {}, {}, 5)
    rc, lines, secs = G.run_qemu(ctx, ram, "unguarded", ctx["dtbmap"][G.props_key({})],
                                 G.cmdline(st), "ubifs-seed")
    ids, done, extra = G.parse(lines)
    res = G.Result()
    got = G.check_common(res, rc, ids, done, extra)
    exp = G.base_vol_exp(None)
    exp.update({"sysfs": "ENOENT", "blank": "OK", "mount": "OK", "keep.write": "OK", "umount": "OK"})
    G.compare(res, got, exp)
    return res, secs, ram


def report(name, res, secs, boots):
    print("%s %s (%d boots, %d checks, %.0fs)" % (
        "PASS" if not res.fail else "FAIL", name, boots, res.checks, secs), flush=True)
    for m in res.fail:
        print("    " + m, flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-j", "--jobs", type=int, default=3)
    ap.add_argument("--only", default="")
    ap.add_argument("--list", action="store_true")
    ap.add_argument("--keep", action="store_true")
    a = ap.parse_args()
    t0 = time.time()
    chains = inherited_chains() + own_chains()
    if a.only:
        chains = [c for c in chains if re.search(a.only, c.name)]
    elif len(chains) != EXPECTED_CASES:
        sys.exit("expected %d cases, built %d" % (EXPECTED_CASES, len(chains)))
    if a.list:
        for c in chains:
            print(c.name, len(c.steps))
        return 0
    for p in list(G.KERNELS.values()) + [HELPER]:
        if not os.path.exists(p):
            sys.exit("missing %s; use run.sh" % p)
    if os.path.isdir(G.RUN):
        shutil.rmtree(G.RUN)
    os.makedirs(G.RUN)
    dt = G.Dtbs()
    dt.want({})
    for c in chains:
        for s in c.steps:
            dt.want(s.props or {})
    dt.build()
    ctx = {"cpio": build_guest(), "dtbmap": dict(dt.files), "cuts": [], "keep": a.keep}
    res, secs, ctx["plain"] = G.format_seed(ctx)
    report("seed.plain", res, secs, 1)
    res2, secs, ctx["ubifs"] = ubifs_seed(ctx, ctx["plain"])
    report("seed.ubifs", res2, secs, 1)
    if res.fail or res2.fail:
        print("RESULT FAIL the seeds are not usable")
        return 1
    total = res.checks + res2.checks
    failed = 0
    boots = 2
    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as ex:
        futs = {ex.submit(run_one, ctx, c): c for c in chains}
        for f in concurrent.futures.as_completed(futs):
            r, secs = f.result()
            c = futs[f]
            report(c.name, r, secs, len(c.steps))
            total += r.checks
            boots += len(c.steps)
            failed += bool(r.fail)
    if ctx["cuts"]:
        cut = {k: sum(s.get(k, 0) for s in ctx["cuts"])
               for k in ("boots", "remount", "ahead", "parity", "unmountable")}
        print("CUTS fired=%(boots)d during_remount=%(remount)d unacknowledged_kept=%(ahead)d "
              "parity_only=%(parity)d parity_unmountable=%(unmountable)d" % cut)
    status = "FAIL" if failed else "PASS-PARTIAL" if a.only else "PASS"
    print("RESULT %s cases=%d failed=%d boots=%d checks=%d time=%.0fs" % (
        status, len(chains) + 2, failed, boots, total, time.time() - t0))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

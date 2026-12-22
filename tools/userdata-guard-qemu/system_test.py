import argparse
import concurrent.futures
import hashlib
import os
import re
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import userdata_test as U
from userdata_test import G

HERE = U.HERE
SNAPSHOT = os.environ.get("USERDATA_SNAPSHOT", "")
STAGE1 = os.path.join(G.REPO, "buildroot/board/cannoli/stage1/init")
SERVICE = os.path.join(G.REPO, "buildroot/board/cannoli/writable-data/S42opendot-data")
IMAGES = ("writable", "nocreds", "plain")
EXPECTED_CASES = 35
WIFI = 'network={\n\tssid="lab-image"\n\tkey_mgmt=NONE\n}\n'
KEYS = "ssh-ed25519 LAB lab-image\n"
ZERO = b"\0\0\0\0"
ONE = b"\0\0\0\1"
SIX = b"\0\0\0\6"

G.PROP["fails"] = "opendot,fail-count"
G.KERNELS["system"] = os.path.join(U.OUT, "kernel-system/out/arch/arm64/boot/Image")

FLAGS = "nosuid nodev noexec noatime nosymfollow"
RW = "ubifs rw %s;" % FLAGS
RO = "ubifs ro %s;" % FLAGS
EMPTY = "tmpfs ro %s;" % FLAGS
BANNER = re.compile(r"rcu: (Hierarchical S?RCU implementation\.|\s*RCU restricting CPUs from |"
                    r"RCU calculated value of |Adjusting geometry for |srcu_init: Setting |"
                    r"\s*Max phase no-delay instances is )")
OPEN = "cache boot_b system_b userdata"
OPEN_B = "cache boot_a system_a userdata"

IMAGE_SCRIPT = r"""
set -eu
umask 022
cd /tmp
unsquashfs -q -n -d root /snapshot/images/rootfs.squashfs > /dev/null
cp /build/lab-probe /build/lab-change root/usr/bin/
cp /lab/S41zlab /lab/S99zlab root/etc/init.d/
chmod 0755 root/usr/bin/lab-probe root/usr/bin/lab-change root/etc/init.d/S41zlab root/etc/init.d/S99zlab
if [ "$IMAGE" != plain ]; then
	install -m 0755 /helper root/usr/bin/opendot-data-save
	install -m 0755 /service root/etc/init.d/S42opendot-data
	mkdir -p root/etc/opendot root/data
	echo 1 > root/etc/opendot/writable-data
fi
if [ "$IMAGE" != nocreds ]; then
	mkdir -p root/etc/wpa_supplicant root/root/.ssh
	cp /build/wifi root/etc/wpa_supplicant/wpa_supplicant.conf
	cp /build/keys root/root/.ssh/authorized_keys
	chmod 0600 root/etc/wpa_supplicant/wpa_supplicant.conf root/root/.ssh/authorized_keys
	chmod 0700 root/root/.ssh
fi
mksquashfs root system.img -comp zstd -b 131072 -noappend -no-progress -quiet -all-root > /dev/null
truncate -s %4096 system.img
cp system.img /build/system-$IMAGE.img
[ -e /build/stage1.cpio ] || zstd -qdc /snapshot/initramfs_inc_data > /build/stage1.cpio
"""


def shell(script, mounts, env=()):
    args = ["run"] + G.HARD + ["--cap-add", "CHOWN", "--cap-add", "FOWNER",
                                "--cap-add", "DAC_OVERRIDE",
                                "--tmpfs", "/tmp:exec,size=600m", "--memory", "1500m"]
    for src, dst, mode in mounts:
        args += ["-v", "%s:%s:%s" % (os.path.abspath(src), dst, mode)]
    for e in env:
        args += ["--env", e]
    r = G.dock(args + ["--entrypoint", "sh", G.TOOLS, "-c", script], capture_output=True, text=True)
    if r.returncode:
        sys.exit("the image build failed:\n" + r.stdout + r.stderr)


def build_images():
    b = os.path.join(U.OUT, "build")
    os.makedirs(b, exist_ok=True)
    if os.path.exists(os.path.join(b, "stage1.cpio")):
        os.unlink(os.path.join(b, "stage1.cpio"))
    with open(os.path.join(b, "wifi"), "w") as f:
        f.write(WIFI)
    with open(os.path.join(b, "keys"), "w") as f:
        f.write(KEYS)
    for probe in ("lab-probe", "lab-change"):
        shell("aarch64-linux-gnu-gcc -static -Os -Wall -Wextra -Werror -o /build/%s /lab/%s.c"
              % (probe, probe), [(HERE, "/lab", "ro"), (b, "/build", "rw")])
    for image in IMAGES:
        shell(IMAGE_SCRIPT, [(HERE, "/lab", "ro"), (b, "/build", "rw"), (SNAPSHOT, "/snapshot", "ro"),
                             (U.HELPER, "/helper", "ro"), (SERVICE, "/service", "ro")],
              ["IMAGE=" + image])
    U.build_guest()
    init = open(os.path.join(b, "init"), "rb").read()
    stage1 = open(os.path.join(b, "stage1.cpio"), "rb").read()
    stage1 += b"\0" * (-len(stage1) % 512)
    script = open(STAGE1, "rb").read()
    prep = {}
    boot = {}
    for image in IMAGES:
        prep[image] = os.path.join(b, "prepare-%s.cpio" % image)
        system = open(os.path.join(b, "system-%s.img" % image), "rb").read()
        manifest = "format 1\nslot-policy uboot\nbytes %d\nsha256 %s\n" % (
            len(system), hashlib.sha256(system).hexdigest())
        boot[image] = os.path.join(b, "boot-%s.cpio" % image)
        with open(boot[image], "wb") as f:
            f.write(stage1 + G.newc([
                ("init", 0o100755, script, (0, 0)),
                ("bin/od", 0o120777, b"busybox", (0, 0)),
                ("bin/readlink", 0o120777, b"busybox", (0, 0)),
                ("etc/opendot/system.manifest", 0o100644, manifest.encode(), (0, 0))]))
        dirs = [(d, 0o040755, b"", (0, 0)) for d in ("dev", "proc", "sys", "tmp", "run", "data")]
        with open(prep[image], "wb") as f:
            f.write(G.newc(dirs + [("dev/console", 0o020600, b"", (5, 1)),
                                   ("system.img", 0o100600, system, (0, 0)),
                                   ("init", 0o100755, init, (0, 0))]))
    return prep, boot


class Boot:
    def __init__(self, want, props=None, args=None, log=(), nolog=(), cut=False, reset=False):
        self.want = want
        self.props = dict({"slot": b"a\0", "trial": ZERO, "reason": b"normal\0", "fails": ZERO},
                          **(props or {}))
        self.args = dict({"token": "second", "update": "system_b"}, **(args or {}))
        self.log = log
        self.nolog = nolog
        self.cut = cut
        self.reset = reset


class Case:
    def __init__(self, name, data, boots, image="writable"):
        self.name = name
        self.data = data
        self.boots = boots
        self.image = image


def good(**kw):
    e = {"state": "persistent", "mount": RW, "skipped": "no", "probe": "none", "marker": "none",
         "expired": "no", "guard": OPEN,
         "name": "Lab", "args": "first", "room": "offset 1", "ca": "no", "key": "no",
         "wifi": "lab-data", "keys": "lab-data lab-image",
         "ssh": "SSH-2.0-dropbear", "save": "0", "saved": "second", "update": "refused",
         "change": "written", "ro_mode": "0"}
    e["passwd"] = ("/etc/wpa_supplicant/wpa_supplicant.conf:0 /root/.ssh/authorized_keys:0")
    e.update({k.replace("_", "."): v for k, v in kw.items() if k != "ro_mode"})
    if "ro_mode" in kw:
        e["ro_mode"] = kw["ro_mode"]
    return e


def alone(state, **kw):
    e = dict(state=state, mount=EMPTY, name="none", args="none", room="none", wifi="lab-image",
             keys="lab-image", save="3", saved="none")
    e.update(kw)
    return good(**e)


def readonly(reason, **kw):
    e = dict(state="read-only: " + reason, mount=RO, save="3", saved="first")
    e.update(kw)
    return good(**e)


NOT_COMMITTED = "this is not a committed boot of a kernel that allows writes"
UNMOUNTED = "unavailable: userdata did not mount"
LEFT = "unavailable: stage 1 left userdata alone"
LATE = "read-only: the mount took too long"
S1_FAILED = r"opendot-stage1: userdata did not mount read-only"
S1_LEFT = r"opendot-stage1: both slots keep failing; leaving userdata alone"
S1_MARKED = r"opendot-stage1: userdata is marked as not mounting; leaving userdata alone"
MARKED = "unavailable: userdata is marked as not mounting"
PROBE_OK = r"opendot-data: userdata mounts; the next boot uses it again"


def cases():
    out = [
        Case("ok.two_boots", "normal", [
            Boot(good(), log=(r"opendot-stage1: copied /mnt/data/opendot/satellite.args",)),
            Boot(good(args="second", saved="third"), args={"token": "third"})]),
        Case("ok.clean_poweroff", "normal", [
            Boot(good(), args={"clean": 1}),
            Boot(good(args="second", saved="third"), args={"token": "third"}, nolog=(r"recovery needed",))]),
        Case("ok.slot_b", "normal", [
            Boot(good(guard=OPEN_B), {"slot": b"b\0"}, {"update": "system_a"})]),
        Case("ok.after_failed_trial", "normal", [Boot(good(), {"reason": b"trial-failed\0"})]),
        Case("ok.stop", "normal", [
            Boot(good(stop="0", stop_state="read-only: stopped", stop_mount=RO, stop_save="3"),
                 args={"stop": 1})]),
        Case("stop.short_write", "normal", [
            Boot(good(stop="0", stop_state="read-only: stopped", stop_mount=RO, stop_save="3",
                      stop_held="yes"),
                 args={"stop": 1, "hold": 2})]),
        Case("stop.long_write", "normal", [
            Boot(good(stop="1", stop_state="persistent: did not stop", stop_mount=RW, stop_save="0",
                      stop_held="yes"),
                 args={"stop": 1, "hold": 60})]),
        Case("stop.write_error", "normal", [
            Boot(good(save="1", saved="first", stop="0", stop_state="read-only: a write failed",
                      stop_mount=RO, stop_save="3", change="refused", ro_mode="1",
                      fired="~fired [1-9]\\d*"),
                 args={"late": "fail,any,1,none,1000000,12", "stop": 1}),
            Boot(good(args="~first|second", saved="third"), args={"token": "third"})]),
        Case("ro.trial", "normal", [
            Boot(readonly(NOT_COMMITTED, guard="cache", change="refused"), {"trial": ONE})]),
        Case("ro.fallback", "normal", [
            Boot(readonly(NOT_COMMITTED, guard="cache", change="refused"), {"reason": b"fallback\0"})]),
        Case("ro.one_failed_boot", "normal", [
            Boot(readonly("the last boot ended abnormally"), {"fails": ONE}), Boot(good())]),
        Case("ro.no_fail_count", "normal", [
            Boot(readonly("the last boot ended abnormally"), {"fails": None})]),
        Case("bad.missing", "missing", [Boot(alone(UNMOUNTED), log=(S1_FAILED,))]),
        Case("bad.empty", "empty", [Boot(alone(UNMOUNTED), log=(S1_FAILED,)),
                                    Boot(alone(UNMOUNTED))]),
        Case("bad.foreign", "foreign", [Boot(alone(UNMOUNTED), log=(S1_FAILED,))]),
        Case("bad.superblock", "superblock", [Boot(alone(UNMOUNTED), log=(S1_FAILED,))]),
        Case("bad.master", "master", [Boot(alone(UNMOUNTED), log=(S1_FAILED,))]),
        Case("bad.log", "log", [Boot(alone(UNMOUNTED), log=(S1_FAILED,))]),
        Case("bad.interrupted_update", "interrupted", [Boot(alone(UNMOUNTED), log=(S1_FAILED,))]),
        Case("bad.full", "full", [
            Boot(readonly(r"~only \d+ KiB are free"))]),
        Case("bad.hang", "normal", [
            Boot(good(state="pending", mount="~.*", expired="yes", save="3", saved="first",
                      release_state=LATE, release_mount=RO, release_save="3",
                      fired="~fired [1-9]\\d*"),
                 args={"arm": "park,any,1,none,1,12", "release": 1}),
            Boot(good(args="~first|second", saved="third"), args={"token": "third"})]),
        Case("bad.hang_and_stop", "normal", [
            Boot(good(state="pending", mount="~.*", expired="yes", save="3", saved="first",
                      stop="1", stop_state="pending", stop_mount="~.*", stop_save="3",
                      release_state=LATE, release_mount=RO, release_save="3",
                      fired="~fired [1-9]\\d*"),
                 args={"arm": "park,any,1,none,1,12", "stop": 1, "release": 1})]),
        Case("bad.write_error", "normal", [
            Boot(good(state="read-only: the change to read-write failed", mount=RO, save="3",
                      saved="first", change="refused", ro_mode="1", fired="~fired [1-9]\\d*"),
                 args={"arm": "fail,any,1,none,1000000,12"}),
            Boot(good())]),
        Case("skip.both_failing", "normal", [
            Boot(alone(LEFT, skipped="failing", probe="cleared", guard="cache", change="refused"),
                 {"reason": b"both-failing\0", "fails": SIX}, log=(S1_LEFT, PROBE_OK)),
            Boot(good(), nolog=(S1_MARKED,))]),
        Case("skip.six_failures", "normal", [
            Boot(alone(LEFT, skipped="failing", probe="cleared"), {"fails": SIX},
                 log=(S1_LEFT, PROBE_OK))]),
        Case("skip.hang_keeps_marker", "normal", [
            Boot(alone(LEFT, skipped="failing", marker="probing", guard="cache", change="refused",
                       fired="fired 1"),
                 {"reason": b"both-failing\0", "fails": SIX},
                 args={"arm": "park,read,1,none,1,12", "clean": 1}, log=(S1_LEFT,)),
            Boot(alone(MARKED, skipped="marked", marker="probing", fired="fired 0"),
                 args={"arm": "park,read,1,none,1,12"}, log=(S1_MARKED,), nolog=(S1_FAILED,)),
            Boot(alone(MARKED, skipped="marked", marker="probing", retry="1",
                       retry_marker="probing", retry_probe="none", fired="fired 1"),
                 args={"arm": "park,read,1,none,1,12", "retry": 1}, log=(S1_MARKED,)),
            Boot(alone(MARKED, skipped="marked", marker="probing", retry="0",
                       retry_marker="none", retry_probe="cleared", wipe="1", wipe_marker="none"),
                 args={"retry": 1, "wipe": 1}, log=(S1_MARKED, PROBE_OK)),
            Boot(good(), nolog=(S1_MARKED,))]),
        Case("skip.unmountable_keeps_marker", "superblock", [
            Boot(alone(LEFT, skipped="failing", probe="kept", marker="probing", guard="cache",
                       change="refused"),
                 {"reason": b"both-failing\0", "fails": SIX}, log=(S1_LEFT,)),
            Boot(alone(MARKED, skipped="marked", marker="probing", retry="1",
                       retry_marker="probing", retry_probe="kept"),
                 args={"retry": 1}, log=(S1_MARKED,), nolog=(S1_FAILED,)),
            Boot(alone(MARKED, skipped="marked", marker="probing"), log=(S1_MARKED,))]),
        Case("skip.wipe", "superblock", [
            Boot(alone(LEFT, skipped="failing", probe="kept", marker="probing", guard="cache",
                       change="refused", wipe="1", wipe_marker="probing"),
                 {"reason": b"both-failing\0", "fails": SIX}, args={"wipe": 1}, log=(S1_LEFT,)),
            Boot(alone(MARKED, skipped="marked", marker="probing", wipe="0", wipe_marker="none"),
                 args={"wipe": 1}, log=(S1_MARKED, PROBE_OK), nolog=(S1_FAILED,)),
            Boot(good(name="none", args="none", room="none", wifi="lab-image", keys="lab-image"),
                 nolog=(S1_MARKED, S1_FAILED))]),
        Case("skip.wipe_needs_marker", "normal", [
            Boot(good(wipe="1", wipe_marker="none"), args={"wipe": 1}),
            Boot(good(args="second", saved="third"), args={"token": "third"})]),
        Case("skip.not_without_access", "normal", [
            Boot(readonly("the last boot ended abnormally", keys="lab-data"), {"fails": SIX},
                 nolog=(S1_LEFT,))], image="nocreds"),
        Case("reset.no_access", "superblock", [
            Boot({}, log=(r"opendot-stage1: no Wi-Fi configuration; resetting",), reset=True)],
             image="nocreds"),
        Case("hostile.folder", "hostile-folder", [
            Boot(good(state="read-only: /data/opendot is not usable", mount=RO, name="none",
                      args="none", room="none", wifi="lab-image", keys="lab-image", save="3",
                      saved="none"),
                 log=(r"not copying /mnt/data/techo5-linux/wpa_supplicant.conf",
                      r"not copying /mnt/data/techo5-linux/authorized_keys"))]),
        Case("hostile.files", "hostile-files", [
            Boot(good(name="none", args="none", room="none", save="1", saved="x" * 40),
                 log=(r"not copying /mnt/data/opendot/name", r"not copying /mnt/data/opendot/api.key",
                      r"not copying /mnt/data/opendot/ha-ca.pem",
                      r"not copying /mnt/data/opendot/room-temp.conf",
                      r"not copying /mnt/data/opendot/satellite.args"))]),
        Case("off.image", "normal", [
            Boot(good(state="none", mount="none;", save="none", saved="none"))], image="plain"),
    ]
    cuts = []
    for i, nth in enumerate((1, 2, 3, 5, 8, 13, 21, 34)):
        cuts.append(Boot({}, args={"arm": "reset,any,%d,%s,1" % (nth, ("none", "part", "full")[i % 3])},
                         cut=True))
    cuts.append(Boot(good(args="~first|second", saved="last"), args={"token": "last"}))
    out.append(Case("cut.remount", "normal", cuts))
    return out


IGNORE = ("seconds", "fired")


def matches(want, got):
    if want.startswith("~"):
        return re.fullmatch(want[1:], got) is not None
    if want.startswith("read-only: ~"):
        return re.fullmatch("read-only: " + want[12:], got) is not None
    return want == got


def run_boot(ctx, ram, case, n, boot, res):
    args = " ".join("og.%s=%s" % kv for kv in boot.args.items())
    line = ("console=ttyAMA0 loglevel=7 printk.devkmsg=on panic=-1 mem=256M "
            "synthnand.phys=0x60000000 " + args)
    rc, lines, secs = G.run_qemu({"cpio": ctx["boot"][case.image]}, ram, "system",
                                 ctx["dtbmap"][G.props_key(boot.props)], line,
                                 "S.%s.%d" % (case.name, n))
    ids, done, extra = G.parse(lines)
    got = {k: v.strip() for k, v in ids}
    where = "boot %d: " % (n + 1)
    text = "\n".join(extra)
    res.checks += 2
    if rc != 0:
        res.bad(where + "qemu exit %s" % rc)
    if boot.cut:
        if done is not None and got.get("fired") != "fired 1":
            res.bad(where + "the cut did not happen")
        return secs, got
    for l in extra:
        if G.FORBIDDEN.search(l) and not any(a.search(l) for a in U.NOISE + [BANNER]) and \
           not ("hang" in case.name and re.search(r"blocked for more", l)):
            res.bad(where + "kernel problem: " + l)
    for rx in boot.log:
        res.checks += 1
        if not re.search(rx, text):
            res.bad(where + "no line " + rx)
    for rx in boot.nolog:
        res.checks += 1
        if re.search(rx, text):
            res.bad(where + "unexpected line " + rx)
    if boot.reset:
        if done is not None:
            res.bad(where + "the system started")
        return secs, got
    if done is None:
        res.bad(where + "the system did not finish its start")
    for k, want in boot.want.items():
        res.checks += 1
        if not matches(want, got.get(k, "missing")):
            res.bad(where + "%s: got [%s] want [%s]" % (k, got.get(k, "missing"), want))
    for k in got:
        if k not in boot.want and k not in IGNORE:
            res.bad(where + "%s: [%s] is not expected" % (k, got[k]))
    return secs, got


def run_case(ctx, case):
    res = G.Result()
    t0 = time.time()
    ram = os.path.join(G.RUN, "S.%s.ram" % case.name)
    subprocess.run(["truncate", "-s", "1088M", ram], check=True)
    st = G.Step("unguarded", "udprepare", {}, {"data": case.data})
    rc, lines, _ = G.run_qemu({"cpio": ctx["prep"][case.image]}, ram, "unguarded",
                              ctx["dtbmap"][G.props_key({})], G.cmdline(st), "S.%s.prepare" % case.name)
    ids, done, extra = G.parse(lines)
    got = G.check_common(res, rc, ids, done, extra, U.NOISE)
    G.compare(res, got, {k: "OK" for k in ("format", "attach", "system_a", "system_b", "data")})
    longest = 0
    fired = 0
    if not res.fail:
        for n, boot in enumerate(case.boots):
            secs, got = run_boot(ctx, ram, case, n, boot, res)
            longest = max(longest, int(got.get("seconds", 0)))
            fired += boot.cut and "seconds" not in got
    if case.name == "cut.remount":
        res.checks += 1
        if fired < 5:
            res.bad("only %d cuts happened before the report" % fired)
    if not res.fail and not ctx["keep"]:
        os.unlink(ram)
    return res, time.time() - t0, longest


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-j", "--jobs", type=int, default=3)
    ap.add_argument("--only", default="")
    ap.add_argument("--list", action="store_true")
    ap.add_argument("--keep", action="store_true")
    a = ap.parse_args()
    t0 = time.time()
    chosen = cases()
    if a.only:
        chosen = [c for c in chosen if re.search(a.only, c.name)]
    elif len(chosen) != EXPECTED_CASES:
        sys.exit("expected %d cases, built %d" % (EXPECTED_CASES, len(chosen)))
    if a.list:
        for c in chosen:
            print(c.name, len(c.boots))
        return 0
    if not os.path.isdir(os.path.join(SNAPSHOT, "images")):
        sys.exit("USERDATA_SNAPSHOT must name a Buildroot result with initramfs_inc_data and images/")
    for p in (G.KERNELS["system"], G.KERNELS["unguarded"], U.HELPER):
        if not os.path.exists(p):
            sys.exit("missing %s; use run.sh" % p)
    G.RUN = os.path.join(U.OUT, "run-system")
    if os.path.isdir(G.RUN):
        shutil.rmtree(G.RUN)
    os.makedirs(G.RUN)
    dt = G.Dtbs()
    dt.want({})
    for c in chosen:
        for b in c.boots:
            dt.want(b.props)
    dt.build()
    prep, boot = build_images()
    ctx = {"dtbmap": dict(dt.files), "prep": prep, "boot": boot, "keep": a.keep}
    total = failed = boots = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as ex:
        futs = {ex.submit(run_case, ctx, c): c for c in chosen}
        for f in concurrent.futures.as_completed(futs):
            c = futs[f]
            r, secs, longest = f.result()
            U.report(c.name, r, secs, len(c.boots) + 1)
            total += r.checks
            boots += len(c.boots) + 1
            failed += bool(r.fail)
    status = "FAIL" if failed else "PASS-PARTIAL" if a.only else "PASS"
    print("RESULT %s cases=%d failed=%d boots=%d checks=%d time=%.0fs" % (
        status, len(chosen), failed, boots, total, time.time() - t0))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

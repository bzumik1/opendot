import re
import subprocess
import sys
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "bootctl-ubi/lab/cannoli"))

import ota
from ota import LabError, need, poll

LAYOUT = 0x7FFFEFFF
CACHE = 11
SLOTS = {"a": (7, 9), "b": (8, 10)}
LEB_PAGES = 63
SYSTEM_PAGES = 134
FIT_PAGES = 132
FIT_REST = FIT_PAGES - LEB_PAGES
COUNTERS = 0x40000000 + 4 + 2048 + 2048 * 64 * 2 + 4096
VERSIONS = tuple(f"1.{i}" for i in range(8))
WRITERS = ("leb-change", "volume-update")
VTBL_CHANGES = 6
VTBL_PAGES = 6
DATA = {"userdata"} if ota.WRITABLE else set()


def other(slot):
    return "b" if slot == "a" else "a"


def pages(data):
    return len(data) // 4096


def lebs(count):
    return -(-count // LEB_PAGES)


def names(slot):
    return {f"boot_{slot}", f"system_{slot}", "cache"} | DATA


def volname(vol):
    return "layout" if vol == LAYOUT else "free" if vol < 0 else ota.VOLUMES[vol]


def counters(b):
    with open(b.dir / "ram", "rb") as f:
        f.seek(COUNTERS)
        raw = f.read(12)
    return tuple(int.from_bytes(raw[i : i + 4], "little") for i in (0, 4, 8))


def guest_counters(b):
    code, out = b.exec("grep '^layout-' /proc/synthnand")
    found = dict(line.split() for line in out.splitlines())
    return tuple(int(found[k]) for k in ("layout-vid", "layout-data", "layout-erase"))


def scan(b):
    best, layout = {}, []
    with open(b.dir / "ram", "rb") as f:
        f.seek(0x20000000 + ota.UBI_FIRST_PEB * 262144)
        for peb in range(2027):
            blk = f.read(262144)
            ec = blk[:64].translate(ota.INVERT)
            if ec[:4] != b"UBI#":
                continue
            vid, data = int.from_bytes(ec[16:20], "big"), int.from_bytes(ec[20:24], "big")
            v = blk[vid : vid + 64].translate(ota.INVERT)
            if v[:4] != b"UBI!":
                continue
            vol, lnum = int.from_bytes(v[8:12], "big"), int.from_bytes(v[12:16], "big")
            sq = int.from_bytes(v[40:48], "big")
            digest = ota.sha(blk[data:])
            if vol == LAYOUT:
                layout.append((peb, int.from_bytes(ec[8:16], "big"), lnum, sq, digest[:16]))
            if (vol, lnum) not in best or best[(vol, lnum)][0] < sq:
                best[(vol, lnum)] = (sq, digest)
    return best, sorted(layout)


def fingerprint(best):
    return {
        name: ota.sha("".join(f"{lnum}:{best[(v, lnum)][1]}," for v, lnum in sorted(best) if v == vol).encode())
        for vol, name in enumerate(ota.VOLUMES)
    }


def mapped(b, vol):
    return sorted(lnum for v, lnum in scan(b)[0] if v == vol)


class Meter:
    def __init__(self, b, strict):
        self.b = b
        self.strict = strict
        poll(lambda: sorted(row[2] for row in scan(b)[1]) == [0, 1], 90, f"{b.name}: two layout PEBs", 3.0)
        self.count = counters(b)
        self.best, self.layout = scan(b)
        self.total = [0, 0, 0]
        self.moved = False
        self.steps = 0
        need(self.count[0] >= 16, f"{b.name}: the layout counter did not see the provisioning: {self.count}")
        need(guest_counters(b) == self.count, f"{b.name}: host and guest disagree on the layout counters")

    def step(self, allowed, want=None):
        now = counters(self.b)
        delta = tuple(n - o for n, o in zip(now, self.count))
        best, layout = scan(self.b)
        before, after = fingerprint(self.best), fingerprint(best)
        changed = sorted(v for v in after if after[v] != before[v])
        same = layout == self.layout
        self.count, self.best, self.layout = now, best, layout
        self.total = [t + d for t, d in zip(self.total, delta)]
        self.moved |= not same
        self.steps += 1
        text = f"vtbl=+{delta[0]}/+{delta[1]}/+{delta[2]} pebs={'same' if same else 'moved'}"
        need(set(changed) <= set(allowed), f"volumes changed {changed}, allowed {sorted(allowed)}")
        if self.strict:
            need(delta == (0, 0, 0) and same, f"the volume table was touched: {text}")
        elif want is not None:
            need(delta[:2] == want, f"{text}, expected +{want[0]}/+{want[1]}")
        return f"{text} changed={','.join(changed) or '-'}"


def ssh(b, kind, stdin, timeout):
    d = b.state / "devices" / b.name / kind
    args = [
        "ssh", "-F", "/dev/null", "-T", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes", "-oHostKeyAlias=opendot",
        f"-oUserKnownHostsFile={d / 'known_hosts'}", "-oGlobalKnownHostsFile=/dev/null",
        "-oHostKeyAlgorithms=ssh-ed25519", "-oIdentitiesOnly=yes", "-oIdentityAgent=none", "-oConnectTimeout=20",
        "-oPreferredAuthentications=publickey", "-i", str(d / "identity"), "-l", "root",
        "-p", str(b.relay.port), "127.0.0.1", "x",
    ]
    try:
        r = subprocess.run(args, input=stdin, capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return 255, "no answer in time"
    return r.returncode, (r.stdout + r.stderr).decode("utf-8", "replace")


def record(b):
    code, out = b.exec(
        "for s in 0 63; do dd if=/dev/ubi0_11 bs=4096 skip=$s count=1 2>/dev/null | dd bs=64 count=1 2>/dev/null | od -An -v -tx1 | tr -d ' \\n'; echo; done"
    )
    rows = [bytes.fromhex(x) for x in out.split()]
    need(len(rows) == 2 and all(len(r) == 64 and r[:4] == b"ODBR" for r in rows), f"{b.name}: record copies {out!r}")
    return [(int.from_bytes(r[8:12], "little"), "ab"[r[12] & 1], r[13]) for r in rows]


def settled(b):
    def look():
        try:
            first = record(b)
            if first[0] != first[1]:
                return None
            time.sleep(3)
            return first[0] if record(b) == first else None
        except (LabError, ValueError):
            return None

    seq, active, flags = poll(look, 180, f"{b.name}: the record copies agree", 1.0)
    return {"seq": seq, "active": active, "flags": flags}


def bootable(rec, slot):
    return bool(rec["flags"] & (1 << "ab".index(slot)))


def observe(b, slot, known):
    boot, system = SLOTS[slot]
    sizes = sorted({pages(p.system) for p in known.values()})
    cmd = f"echo FIT $(/lab/ctl fit {boot} 2>/dev/null | sed -n 1p); "
    for n in sizes:
        cmd += f"echo SYS {n} $(dd if=/dev/ubi0_{system} bs=4096 count={n} 2>/dev/null | sha256sum | cut -c1-64); "
    cmd += "echo MARK $(cat " + " ".join(f"/sys/class/ubi/ubi0_{v}/upd_marker" for v in (7, 8, 9, 10)) + ")"
    code, out = b.exec(cmd, 300)
    found = re.search(r"^FIT fit ([0-9a-f]{64}) \d+$", out, re.M)
    fit = "none"
    if found:
        fit = next((k for k, p in known.items() if p.fit_sha == found[1]), "other")
    sums = dict(re.findall(r"^SYS (\d+) ([0-9a-f]{64})$", out, re.M))
    system_state = next((k for k, p in known.items() if sums.get(str(pages(p.system))) == p.system_sha), "torn")
    marks = re.search(r"^MARK ([01 ]+)$", out, re.M)
    need(marks, f"{b.name}: no update markers in {out!r}")
    return fit, system_state, marks[1].replace(" ", "")


def prepare(b, slot):
    want = ota.guard_texts(f"cache boot_{slot} system_{slot}")
    poll(lambda: b.exec("cat /sys/class/ubi/opendot_guard")[1] in want, 90, f"{b.name}: the guard opens slot {slot}", 2.0)
    listing = (b.state / "approved").read_bytes()
    poll(
        lambda: ota.rssh(b, "control", f"approve {len(listing)}\n".encode() + listing)[1].startswith("ok"),
        90, f"{b.name}: approve over the control key", 3.0,
    )


def request(b, slot, build):
    seq = settled(b)["seq"]
    boot = b.exec("tr -d - < /proc/sys/kernel/random/boot_id")[1].strip()
    return ota.header(build, boot, slot=slot, seq=seq) + build.system + build.fit


def full(b, slot, build):
    prepare(b, slot)
    started = time.time()
    code, out = ssh(b, "install", request(b, slot, build), 900)
    need(code == 0 and "installed" in out, f"install of {build.version}: {code} {out[-300:]!r}")
    return time.time() - started


def whole(b, slot, build):
    fit, system, marks = observe(b, slot, {"new": build})
    rec = settled(b)
    need((fit, system) == ("new", "new"), f"slot {slot} holds fit={fit} system={system}, not {build.version}")
    need(bootable(rec, slot), f"slot {slot} is not bootable after its install: {rec}")
    need(marks == "0000", f"update markers {marks} after a whole install")
    boot, system_vol = SLOTS[slot]
    for vol, count in ((boot, lebs(pages(build.fit))), (system_vol, lebs(pages(build.system)))):
        poll(lambda v=vol, c=count: mapped(b, v) == list(range(c)), 90, f"{b.name}: only {count} LEBs of {volname(vol)} stay mapped", 3.0)


def trace(b):
    code, out = b.exec("cat /proc/synthnand_log", 120)
    rows = []
    for line in out.splitlines():
        f = line.split()
        if len(f) == 6:
            rows.append((f[0], int(f[4]), int(f[5])))
    return rows


def brief(rows, slot):
    out = []
    for cls, vol, lnum in rows:
        if cls != "vid" and not (cls == "erase" and vol in SLOTS[slot]):
            continue
        word = f"{cls} {volname(vol)}"
        if out and out[-1][0] == word:
            out[-1][1] += 1
        else:
            out.append([word, 1])
    return " > ".join(f"{word} x{n}" for word, n in out)


def calibrate(b, m, slot, old, new):
    boot, system = SLOTS[slot]
    prepare(b, slot)
    b.exec("echo logreset > /proc/synthnand")
    took = full(b, slot, new)
    rows = trace(b)
    whole(b, slot, new)

    def count(cls, vol):
        return sum(1 for c, v, _ in rows if c == cls and v == vol)

    order = brief(rows, slot)
    if m.strict:
        got = [(c, v, l) for c, v, l in rows if (c in ("vid", "erase") and v in (boot, system)) or (c == "vid" and v == CACHE)]
        want = (
            [("erase", boot, i) for i in range(lebs(pages(old.fit)))]
            + [("erase", system, i) for i in range(lebs(pages(old.system)))]
            + [("vid", system, i) for i in range(lebs(pages(new.system)))]
            + [("vid", boot, i) for i in range(1, lebs(pages(new.fit)))]
            + [("vid", boot, 0)]
        )
        both = [("vid", CACHE, 0), ("vid", CACHE, 1)]
        need(sorted(got[:2]) == both and sorted(got[-2:]) == both, f"record writes {got[:2]} and {got[-2:]}, order {order}")
        slip = next((i for i, (g, w) in enumerate(zip(got[2:-2], want)) if g != w), min(len(got) - 4, len(want)))
        need(got[2:-2] == want, f"write {slip} is {got[2:-2][slip:slip + 1]}, expected {want[slip:slip + 1]}, order {order}")
        need(
            (count("data", system), count("data", boot), count("data", CACHE)) == (pages(new.system), pages(new.fit), 4),
            f"data pages system={count('data', system)} boot={count('data', boot)} cache={count('data', CACHE)}",
        )
        strangers = {volname(v) for c, v, _ in rows if v not in (boot, system, CACHE) and not (v < 0 and c == "ec")} - DATA
        need(not strangers, f"writes outside the slot and the record: {sorted(strangers)}")
        text = m.step(names(slot))
    else:
        seen = (count("vid", LAYOUT), count("data", LAYOUT))
        text = m.step(names(slot), (2 * VTBL_CHANGES, 2 * VTBL_CHANGES * VTBL_PAGES))
        need(seen == (2 * VTBL_CHANGES, 2 * VTBL_CHANGES * VTBL_PAGES), f"the log holds {seen} layout writes")
    return f"{old.version}->{new.version} in slot {slot} in {took:.0f}s, order: {order}; {text}"


def strike(b, slot, arm, new):
    where, cls, nth, torn = arm
    vol = {"boot": SLOTS[slot][0], "system": SLOTS[slot][1], "cache": CACHE, "layout": LAYOUT}[where]
    prepare(b, slot)
    payload = request(b, slot, new)
    code, out = b.exec(f"echo 'arm reset {cls} {nth} {torn} 1 {vol}' > /proc/synthnand")
    need(code == 0, f"arm: {out!r}")
    boots = b.boots
    b.power_cut = True
    code, out = ssh(b, "install", payload, 900)
    if "installed" in out:
        b.power_cut = False
        raise LabError(f"the fault never fired: {out[-200:]!r}")
    return boots, out


def judge(b, m, slot, old, new, expect):
    active = other(slot)
    last = b.history[-1]
    need(last["slot"] == active and last["reason"] == "normal", f"loader after the cut {last}")
    fit, system, marks = observe(b, slot, {"old": old, "new": new})
    rec = settled(b)
    able = bootable(rec, slot)
    need(rec["active"] == active and bootable(rec, active), f"record after the cut {rec}")
    need(fit in ("old", "new", "none"), f"boot_{slot} holds a FIT of neither build")
    need(fit == "none" or system == fit, f"a whole {fit} FIT next to a {system} system")
    need(fit != "none" or not able, f"the record calls slot {slot} bootable without a FIT")
    if m.strict:
        need(marks == "0000", f"update markers {marks}")
    need(expect is None or (fit, system, able) == expect, f"found fit={fit} system={system} bootable={able}, expected {expect}")
    return f"loader normal slot={active}, slot {slot} fit={fit} system={system} bootable={able} markers={marks}"


def cut(b, m, slot, arm, expect, old, new):
    boots, out = strike(b, slot, arm, new)
    try:
        b.wait_up(300, boots)
    except LabError as e:
        b.power_cut = False
        raise LabError(f"{e}; installer said {out[-200:]!r}")
    found = judge(b, m, slot, old, new, expect)
    first = m.step(names(slot))
    full(b, slot, new)
    whole(b, slot, new)
    second = m.step(names(slot))
    return f"{' '.join(map(str, arm))}: {found}, {first}; whole install after it, {second}"


def window(b, m, slot, arm, old, new, bundle):
    boots, out = strike(b, slot, arm, new)
    poll(lambda: getattr(b, "error", None), 300, "the loader gives up")
    need("loader failed" in str(b.error), f"board loop: {b.error}")
    said = [line for line in b.con.lines[-80:] if "code: 30" in line or "Read-only file system" in line]
    need(said, f"no read-only refusal in the loader output: {str(b.error)[-300:]}")
    first = m.step(names(slot))
    b.provision_keys(bundle)
    b.error = None
    b.thread = None
    b.go()
    b.wait_up(300, boots)
    found = judge(b, m, slot, old, new, None)
    second = m.step(names(slot) | {"userdata"})
    full(b, slot, new)
    whole(b, slot, new)
    third = m.step(names(slot))
    return (
        f"{' '.join(map(str, arm))}: read-only attach refused ({said[-1].strip()[-70:]}), {first}; "
        f"read-write attach repaired it, {second}; {found}; whole install after it, {third}"
    )


def update(c, b, name, version, slot):
    r = ota.install(c, b, name, version)
    need(r["state"] == "done", f"install {r}")
    poll(
        lambda: ota.running(c, name).get("version") == version and ota.running(c, name).get("committed"),
        600, f"{version} committed", 2.0,
    )
    run = ota.running(c, name)
    need(run["slot"] == slot and run["reason"] == "trial", f"running {run}")
    ota.clear_fail(b)
    boots = b.boots
    b.exec("sync; reboot -f", nowait=True)
    b.wait_up(300, boots)
    last = b.history[-1]
    need(last["reason"] == "normal" and last["slot"] == slot, f"after the plain reset {last}")
    poll(lambda: ota.running(c, name).get("slot") == slot and ota.running(c, name).get("committed"), 180, "committed again", 2.0)
    return f"{version} into slot {slot}: trial, commit, plain reset, loader normal slot={slot}"


def rollback(c, b, name, version, slot, by_cut):
    active = other(slot)
    stop = ota.trial_hook(b)
    exits = len(b.exits)
    req = ota.rid()
    need(c.api(f"install {req} {name} {version}").get("ok"), "install refused")
    boots = b.boots
    poll(lambda: b.boots > boots and b.guest and b.guest.ready and b.guest.mode == "system", 900, "trial boot", 0.5)
    need(b.history[-1]["reason"] == "trial" and b.history[-1]["slot"] == slot, f"history {b.history[-1]}")
    ota.guard(b, "cache")
    if by_cut:
        b.cut_power()
    boots = b.boots
    poll(lambda: len(b.exits) >= exits + 2, 700, "end of the trial", 0.5)
    how, lasted = b.exits[exits + 1]
    need(how == ("cut" if by_cut else "watchdog"), f"trial ended by {how} after {lasted:.0f}s")
    poll(lambda: b.boots > boots and b.guest and b.guest.ready and b.guest.mode == "system", 300, "fallback boot", 1.0)
    last = b.history[-1]
    need(last["slot"] == active and last["reason"] == ("normal" if by_cut else "trial-failed"), f"fell back to {last}")
    b.relay.block(False)
    r = ota.wait_result(c, req, 900)
    need(r["state"] == "failed" and r["error"] == "trial_failed", f"job after the rollback {r}")
    stop.set()
    ota.clear_fail(b)
    run = poll(lambda: ota.running(c, name).get("committed") and ota.running(c, name), 200, "committed again", 2.0)
    need(run["slot"] == active, f"running {run}")
    return f"trial of {version} in slot {slot} ended by {how} after {lasted:.0f}s, loader {last['reason']} slot={active}, job {r['error']}"


CASES = [
    ("disable-first", ("cache", "data", 1, "part"), ("old", "old", True)),
    ("disable-second", ("cache", "data", 2, "parity"), ("old", "old", False)),
    ("fit-wipe-before", ("boot", "erase", 1, "none"), ("old", "old", False)),
    ("fit-wipe-torn", ("boot", "erase", 1, "part"), ("none", "old", False)),
    ("fit-wipe-after", ("boot", "erase", 2, "none"), ("none", "old", False)),
    ("system-wipe-torn", ("system", "erase", 2, "part"), ("none", "torn", False)),
    ("system-header-torn", ("system", "vid", 1, "part"), ("none", "torn", False)),
    ("system-middle-torn", ("system", "data", 70, "part"), ("none", "torn", False)),
    ("system-middle-short", ("system", "data", 70, "none"), ("none", "torn", False)),
    ("system-last-before", ("system", "vid", lebs(SYSTEM_PAGES), "none"), ("none", "torn", False)),
    ("system-last-torn", ("system", "data", SYSTEM_PAGES - 1, "part"), ("none", "torn", False)),
    ("system-written", ("system", "data", SYSTEM_PAGES, "full"), ("none", "new", False)),
    ("fit-first-before", ("boot", "vid", 1, "none"), ("none", "new", False)),
    ("fit-middle-torn", ("boot", "data", 30, "part"), ("none", "new", False)),
    ("fit-head-before", ("boot", "vid", lebs(FIT_PAGES), "none"), ("none", "new", False)),
    ("fit-head-header-torn", ("boot", "vid", lebs(FIT_PAGES), "part"), ("none", "new", False)),
    ("fit-head-torn", ("boot", "data", FIT_REST + 31, "part"), ("none", "new", False)),
    ("fit-head-short", ("boot", "data", FIT_REST + 31, "none"), ("none", "new", False)),
    ("fit-head-last-torn", ("boot", "data", FIT_PAGES, "part"), ("none", "new", False)),
    ("fit-written", ("boot", "data", FIT_PAGES, "full"), ("new", "new", False)),
    ("commit-first", ("cache", "data", 3, "part"), ("new", "new", False)),
    ("commit-second", ("cache", "data", 4, "parity"), ("new", "new", True)),
]

BASELINE_CASES = [
    ("vtbl-first-copy-torn", ("layout", "data", 3, "part"), ("old", "old", False), False),
    ("vtbl-between-copies", ("layout", "vid", 2, "none"), None, True),
    ("vtbl-second-copy-torn", ("layout", "data", VTBL_PAGES + 3, "part"), None, True),
    ("system-middle-torn", ("system", "data", 70, "part"), ("none", "torn", False), False),
    ("fit-middle-torn", ("boot", "data", 30, "part"), ("none", "new", False), False),
]


class Run:
    def __init__(self, writer):
        self.writer = writer
        self.strict = writer == "leb-change"
        self.failed = []
        self.meters = {}

    def say(self, text):
        print(f"LAB ebch {self.writer} {text}", flush=True)

    def case(self, board, name, fn):
        started = time.time()
        try:
            text = fn()
            self.say(f"{board}/{name} ok {text} ({time.time() - started:.0f}s)")
            return True
        except Exception as e:
            self.failed.append(f"{board}/{name}")
            self.say(f"{board}/{name} FAILED {type(e).__name__}: {e} ({time.time() - started:.0f}s)")
            return False

    def start(self, lab, name):
        b, c = ota.start_board(lab, name, versions=VERSIONS, running="1.0")
        built = b.exec("/usr/bin/opendot-ubi-install --writer")[1].strip()
        need(built == self.writer, f"{name}: the guest writes slots with {built}")
        return b, c

    def meter(self, b):
        self.meters[b.name] = Meter(b, self.strict)
        return self.meters[b.name]


def restore(b, m, slot, build):
    b.power_cut = False
    poll(lambda: b.guest and b.guest.ready and b.guest.mode == "system" and not b.guest.done.is_set(), 300, "a running system")
    full(b, slot, build)
    whole(b, slot, build)
    try:
        m.step(set(ota.VOLUMES))
    except LabError:
        pass


def flow_updates(run, lab):
    name = "ab"
    b, c = run.start(lab, name)
    m = run.meter(b)
    want = None if run.strict else (2 * VTBL_CHANGES, 2 * VTBL_CHANGES * VTBL_PAGES)

    def good(version, slot):
        text = update(c, b, name, version, slot)
        whole(b, slot, lab.builds[version])
        return f"{text}; {m.step(names(slot), want)}"

    def bad(version, slot, by_cut):
        text = rollback(c, b, name, version, slot, by_cut)
        return f"{text}; {m.step(names(slot), want)}"

    plan = [
        ("a-to-b", lambda: good("1.1", "b")),
        ("b-to-a", lambda: good("1.2", "a")),
        ("rollback-power-cut", lambda: bad("1.3", "b", True)),
        ("rollback-watchdog", lambda: bad("1.4", "b", False)),
        ("repeat-b", lambda: good("1.5", "b")),
        ("repeat-a", lambda: good("1.6", "a")),
        ("repeat-b-again", lambda: good("1.7", "b")),
    ]
    for case, fn in plan:
        if not run.case(name, case, fn):
            break


def flow_cuts(run, lab, slot):
    name = f"cut-{slot}"
    b, c = run.start(lab, name)
    if slot == "a":
        update(c, b, name, "1.1", "b")
        held, pair, last = lab.builds["1.0"], ("1.2", "1.3"), "1.4"
    else:
        held, pair, last = lab.old, ("1.1", "1.2"), "1.3"
    c.stop()
    m = run.meter(b)
    first = lab.builds[pair[0]]
    if not run.case(name, "order", lambda: calibrate(b, m, slot, held, first)):
        return
    held = first
    for i, (case, arm, expect) in enumerate(CASES):
        new = lab.builds[pair[(i + 1) % 2]]
        if not run.case(name, case, lambda: cut(b, m, slot, arm, expect, held, new)):
            if not run.case(name, f"{case}-restore", lambda: restore(b, m, slot, new)):
                return
        held = new
    c = lab.controller(b)

    def closing():
        text = update(c, b, name, last, slot)
        whole(b, slot, lab.builds[last])
        return f"{text}; {m.step(names(slot))}"

    run.case(name, "controller-update", closing)


def flow_baseline(run, lab):
    name, slot = "base", "b"
    b, c = run.start(lab, name)
    c.stop()
    m = run.meter(b)
    bundle = lab.keys_dir / f"bundle-{name}.tar"
    first = lab.builds["1.1"]
    if not run.case(name, "order", lambda: calibrate(b, m, slot, lab.old, first)):
        return
    held = first
    for i, (case, arm, expect, breaks) in enumerate(BASELINE_CASES):
        new = lab.builds[("1.1", "1.2")[(i + 1) % 2]]
        if breaks:
            fn = lambda: window(b, m, slot, arm, held, new, bundle)
        else:
            fn = lambda: cut(b, m, slot, arm, expect, held, new)
        if not run.case(name, case, fn):
            return
        held = new


def guarded(run, name, fn):
    try:
        fn()
    except Exception as e:
        run.failed.append(f"{name}/flow")
        run.say(f"{name}/flow FAILED {type(e).__name__}: {e}")


def main(writer):
    if writer not in WRITERS:
        print(f"LAB ebch FAILED unknown writer {writer}", flush=True)
        return 2
    lab = ota.Lab()
    lab.old = ota.Build("0.9", 200, 200)
    lab.builds = {"1.0": ota.Build("1.0", 260, 200)}
    for version in VERSIONS[1:]:
        lab.builds[version] = ota.Build(version, SYSTEM_PAGES, FIT_PAGES)
    run = Run(writer)
    flows = {"ab": lambda: flow_updates(run, lab)}
    if run.strict:
        flows["cut-b"] = lambda: flow_cuts(run, lab, "b")
        flows["cut-a"] = lambda: flow_cuts(run, lab, "a")
    else:
        flows["base"] = lambda: flow_baseline(run, lab)
    wanted = sys.argv[2:] or list(flows)
    try:
        threads = [threading.Thread(target=guarded, args=(run, n, flows[n])) for n in wanted]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
    finally:
        lab.close()
    total = [0, 0, 0]
    for name, m in sorted(run.meters.items()):
        total = [t + d for t, d in zip(total, m.total)]
        run.say(f"{name} total steps={m.steps} vtbl=+{m.total[0]}/+{m.total[1]}/+{m.total[2]} pebs={'moved' if m.moved else 'same'}")
    touched = any(total) or any(m.moved for m in run.meters.values())
    if run.strict and touched:
        run.failed.append("volume table touched")
    if not run.strict and not total[0]:
        run.failed.append("the baseline never wrote the volume table")
    if len(run.meters) != len(wanted):
        run.failed.append("a board never started")
    run.say(f"total vtbl-vid-writes={total[0]} vtbl-data-writes={total[1]} vtbl-erases={total[2]}")
    run.say("FAILED " + ", ".join(sorted(run.failed)) if run.failed else "PASSED")
    return 1 if run.failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1] if len(sys.argv) > 1 else ""))

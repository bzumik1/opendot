import argparse
import concurrent.futures
import json
import os
import re
import sys
import threading
import time
import traceback

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bl2
import machine as M
import nand as N
import replay

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.environ.get("UBOOT_LAB_OUT", os.path.join(HERE, "../../out/uboot-ota"))
A, B = 0, 1
TOP, SECOND, ARMED, REJECTED = 0x8F, 0x8E, 0x1F, 0x0E
REFUSED = {"E1", "E13"}
UNCOMMITTED = (
    {"reason": "trial", "trial": 1}, {"reason": "key", "trial": 1}, {"reason": "fallback"},
    {"reason": "fallback-load-failed"}, {"reason": "manual"}, {"reason": "both-failing"},
)


class Failed(Exception):
    pass


class Case:
    def __init__(self, name):
        self.name = name
        self.checks = 0
        self.failures = []
        self.boots = 0
        self.notes = []
        self.lock = threading.Lock()

    def check(self, good, message):
        with self.lock:
            self.checks += 1
            if not good:
                self.failures.append(message)
        return good

    def equal(self, got, want, what):
        return self.check(got == want, "%s: %r instead of %r" % (what, got, want))

    def need(self, good, message):
        if not self.check(good, message):
            raise Failed(message)

    def note(self, text):
        with self.lock:
            self.notes.append(text)


class Lab:
    def __init__(self, options):
        self.options = options
        os.makedirs(OUT, exist_ok=True)
        self.machine = M.Machine(OUT, options.kernel, options.guest)
        self.images = {}
        self.names = {}
        for name in sorted(os.listdir(options.images)):
            with open(os.path.join(options.images, name), "rb") as f:
                self.images[name] = f.read()
            self.names[bl2.loadable(self.images[name])] = name
        self.pool = concurrent.futures.ThreadPoolExecutor(options.jobs)
        self.slots = threading.Semaphore(options.jobs)
        self.stages = {}
        self.stage_lock = threading.RLock()
        self.first = self.base("base")

    def id(self, name):
        return bl2.loadable(self.images[name])

    def name(self, loader):
        return self.names.get(loader, loader)

    def misc(self, a=TOP, b=0x3E, magic=bl2.MAGIC):
        raw = bytearray(b"".join(N.pattern(6, 0, page) for page in range(N.LEB // N.PAGE)))
        raw[bl2.RECORD:bl2.READ] = magic + bytes([1, a, b, 0])
        return bytes(raw)

    def base(self, name, a="1a", b="1b", misc=None, extra=None, renamed=None):
        contents = {}
        for volume, image in (("uboot_a", a), ("uboot_b", b)):
            data = self.images[image] if isinstance(image, str) else image
            for lnum in range(4):
                contents[volume, lnum] = data[lnum * N.LEB:(lnum + 1) * N.LEB]
        contents["misc", 0] = misc or self.misc()
        for lnum in range(2):
            contents["cache", lnum] = M.cache_record()
        contents.update(extra or {})
        path = os.path.join(self.machine.run, name + ".flash")
        if os.path.exists(path):
            os.unlink(path)
        return N.Nand(N.create(path, contents, M.BL2, renamed))

    def linux(self, case, nand, loader, step, tag="", allowed=(), system=None, healthy=True, **more):
        with self.slots:
            run = self.machine.boot(case.name + "-" + tag if tag else case.name, nand, loader,
                                    step, system, **more)
        with case.lock:
            case.boots += 1
            tag = "%s boot %d" % (tag, case.boots)
        case.equal(run.code, 0, tag + " exit code")
        case.equal(run.bad_kernel_lines(), [], tag + " kernel log")
        self.untouched(case, nand, run, tag, allowed)
        if healthy:
            case.need(run.get("end") == "ok" and run.get("attach") == "ok",
                      "%s ended with %r, attach %r, see %s"
                      % (tag, run.get("end"), run.get("attach"), run.log))
            case.equal(run.get("failed"), None, tag + " step")
            case.equal(run.nand.get("overwrites"), 0, tag + " pages programmed twice")
        return run

    def untouched(self, case, before, run, tag, allowed):
        ops = [replay.Op(line) for line in run.ops]
        layout = [op for op in ops if op.volume == N.LAYOUT and op.kind != "read"]
        case.equal(layout, [], tag + " writes to the UBI volume table")
        case.equal(run.stray, [], tag + " changes outside of the log")
        for peb in N.BL2_BLOCKS:
            case.check(run.after.block(peb).same(before.block(peb)),
                       "%s: BL2 block %d changed" % (tag, peb))
        old, new = before.map(), run.after.map()
        fixed = N.PINNED + tuple(v for v in ("uboot_a", "uboot_b", "misc") if v not in allowed)
        for name, lebs in N.VOLUMES:
            for lnum in range(lebs):
                was, now = old.get((N.IDS[name], lnum), []), new.get((N.IDS[name], lnum), [])
                if name in fixed:
                    good = was == now and all(
                        before.block(peb).same(run.after.block(peb)) for peb in was)
                    if len(was) > 1:
                        good = now and run.after.contents(now[-1]) in [
                            before.contents(peb) for peb in was]
                    case.check(good, "%s: %s:%d changed" % (tag, name, lnum))
                elif name not in allowed and was != now:
                    good = len(now) == 1 and run.after.contents(now[0]) in [
                        before.contents(peb) for peb in was]
                    case.check(good, "%s: %s:%d has other data" % (tag, name, lnum))
        for lnum in range(2):
            case.check(old[N.LAYOUT, lnum] == new.get((N.LAYOUT, lnum)),
                       "%s: volume table copy %d moved" % (tag, lnum))
        case.equal(self.around(run.after), self.around(before), tag + " misc outside of the record")

    @staticmethod
    def around(nand):
        out = set()
        for peb in nand.map().get((N.IDS["misc"], 0), []):
            if not nand.whole(peb):
                continue
            raw = bytes(nand.block(peb).data[N.PAGE:])
            out.add(raw[:0x365] + raw[0x367:])
        return out

    @staticmethod
    def pair(nand):
        raw = nand.volume("misc")
        return raw[0x365], raw[0x366]

    @staticmethod
    def blank(nand):
        return all(not any(nand.block(peb).flags) for blocks in N.RESERVES for peb in blocks)

    @staticmethod
    def no_records(nand):
        return all(nand.block(blocks[0]).data[:N.PAGE] == b"\xff" * N.PAGE for blocks in N.RESERVES)

    def power(self, case, nand, policy="newest-crc", hanging=(), refused=(), **faults):
        after = nand.fork()
        try:
            attempts = bl2.Bl2(policy, **faults).start(after, hanging, refused)
        except bl2.Stuck as stuck:
            raise Failed("the unit does not come up: %s" % [
                (slot, self.name(loader)) for slot, loader in stuck.args[0]])
        return after, attempts

    def stage(self, name):
        with self.stage_lock:
            if name not in self.stages:
                self.stages[name] = STAGES[name](self)
            return self.stages[name]

    def step(self, name, nand, loader, step, action=None, guard=None, allowed=(), **more):
        case = Case("stage-" + name)
        run = self.linux(case, nand, loader, step, allowed=allowed + ("misc",), whole=True, **more)
        if action:
            case.equal(run.get("action"), action, "action")
        if guard:
            case.equal(run.status("guard"), guard, "guard")
        if case.failures:
            raise Failed("%s: %s, see %s" % (name, "; ".join(case.failures), run.log))
        run.before = nand
        run.loader = loader
        run.name = name
        return run


def reach(lab, previous, want, hanging=()):
    case = Case("reach")
    after, attempts = lab.power(case, previous, hanging=hanging)
    if attempts[-1][1] != lab.id(want):
        raise Failed("BL2 starts %s instead of %s" % (lab.name(attempts[-1][1]), want))
    return after


def stage_armed(lab):
    return lab.step("armed", lab.first, lab.id("1a"), "auto", "update", "armed b",
                    ("uboot_b",), build=2)


def stage_committed(lab):
    nand = reach(lab, lab.stage("armed").after, "2b")
    return lab.step("committed", nand, lab.id("2b"), "auto", "commit", "stable b erased")


def stage_sync(lab):
    nand = reach(lab, lab.stage("committed").after, "2b")
    return lab.step("sync", nand, lab.id("2b"), "auto", "sync", "armed a", ("uboot_a",), build=3)


def stage_synced(lab):
    nand = reach(lab, lab.stage("sync").after, "2a")
    return lab.step("synced", nand, lab.id("2a"), "auto", "commit", "stable a erased")


def stage_armed_again(lab):
    nand = reach(lab, lab.stage("synced").after, "2a")
    return lab.step("armed-again", nand, lab.id("2a"), "auto", "update", "armed b",
                    ("uboot_b",), build=3)


def stage_committed_again(lab):
    nand = reach(lab, lab.stage("armed-again").after, "3b")
    return lab.step("committed-again", nand, lab.id("3b"), "auto", "commit", "stable b erased")


def stage_repaired(lab):
    nand = reach(lab, lab.stage("armed").after, "1a", (lab.id("2b"),))
    return lab.step("repaired", nand, lab.id("1a"), "idle", None, "stable a erased")


def stage_expired(lab):
    nand = reach(lab, lab.stage("armed").after, "2b")
    return lab.step("expired", nand, lab.id("2b"), "expire", None, "repaired a erased")


def stage_sync_failed(lab):
    nand = reach(lab, lab.stage("sync").after, "2b", (lab.id("2a"),))
    return lab.step("sync-failed", nand, lab.id("2b"), "idle", None, "stable b erased", ("uboot_a",))


def stage_derived(lab):
    nand = lab.stage("committed").after.fork()
    broken = nand.map()[N.IDS["uboot_a"], 0][0]
    nand.erase(broken)
    nand.program(broken, 0, N.ec_header(5))
    return lab.step("derived", nand, lab.id("2b"), "idle", None, "stable b", ("uboot_a",))


STAGES = {
    "armed": stage_armed, "committed": stage_committed, "sync": stage_sync,
    "synced": stage_synced, "armed-again": stage_armed_again,
    "committed-again": stage_committed_again, "repaired": stage_repaired,
    "expired": stage_expired, "sync-failed": stage_sync_failed, "derived": stage_derived,
}
UNTESTED = {
    "armed": "2b", "committed": "2b", "sync": "2a", "synced": "2a", "armed-again": "3b",
    "committed-again": "3b", "repaired": "2b", "expired": "2b", "sync-failed": "2a", "derived": "2a",
}
WRITES = {"armed": "uboot_b", "sync": "uboot_a", "armed-again": "uboot_b",
          "sync-failed": "uboot_a", "derived": "uboot_a"}


class Settle:
    def __init__(self, lab, case, stage):
        self.lab = lab
        self.case = case
        self.stage = stage
        self.untested = lab.id(UNTESTED[stage])
        self.done = {}
        self.lock = threading.Lock()
        self.states = 0

    def linux(self, nand, loader, system):
        key = nand.key(), loader, repr(system)
        with self.lock:
            mine = key not in self.done
            if mine:
                self.done[key] = concurrent.futures.Future()
                self.states += 1
                number = self.states
        if mine:
            try:
                run = self.lab.linux(self.case, nand, loader, "idle", "state-%d" % number,
                                     ("uboot_a", "misc"), system)
                pair = self.lab.pair(run.after)
                text = "%s %s" % (run.status("guard"), run.get("settled.problem"))
                self.done[key].set_result((run.after, run.status("guard"), pair, text, run.log))
            except Exception as e:
                self.done[key].set_exception(e)
        return self.done[key].result()

    def follow(self, tag, nand, policy, hang, committed, faults=None):
        lab, case = self.lab, self.case
        hanging = (self.untested,) if hang else ()
        copy_of_running = lab.name(self.untested).endswith("a")
        blind = copy_of_running and not bl2.Bl2(policy).finds_record(nand)
        most = 3 if blind else 1
        starts = 0
        proven = committed
        path = []
        for turn in range(8):
            nand, attempts = lab.power(case, nand, policy, hanging, **(faults or {}))
            path.append("+".join("%s:%s" % (slot, lab.name(loader)) for slot, loader in attempts))
            if not proven:
                starts += sum(loader == self.untested for _, loader in attempts)
            loader = attempts[-1][1]
            system = {"fail": 1} if turn == 0 else {}
            if starts > 1:
                case.check(loader == lab.id(lab.name(self.untested)[:-1] + "b"),
                           "%s: %d starts do not end in the proven copy: %s" % (tag, starts, path))
            before = lab.pair(nand)
            nand, guard, pair, text, log = self.linux(nand, loader, system)
            path.append(text)
            case.check(starts <= most, "%s: untested loader started %d times: %s" % (tag, starts, path))
            case.check(before[0] & 15 != before[1] & 15 and pair[0] & 15 != pair[1] & 15,
                       "%s: equal priorities, %s" % (tag, log))
            bad = pair[A if lab.name(self.untested).endswith("a") else B]
            if not proven:
                case.check(not bad & 0x80 or bad == before[A if bad == pair[A] else B],
                           "%s: untested loader marked successful, %s" % (tag, log))
            if guard and re.fullmatch(r"stable [ab]( erased)?", guard) and lab.no_records(nand):
                again, attempts = lab.power(case, nand, policy, hanging)
                quiet = again.key() == nand.key()
                good = len(attempts) == 1 and attempts[0][1] == loader and quiet
                case.check(good, "%s: not quiet after %s, %s" % (tag, path, log))
                return
            case.check(guard is not None and (
                guard.startswith(("trial", "repaired")) or guard == "none top-not-running"
                or (guard.startswith("stable") and not lab.no_records(nand))),
                "%s: guard %r, %s" % (tag, guard, log))
        case.check(False, "%s: no stable end: %s" % (tag, path))


def writes(ops):
    return [line for line in ops if not line.startswith("read ")]


def matrix(stage):
    def run(lab, case):
        recorded = lab.stage(stage)
        history = replay.Replay(recorded.before, recorded.after, writes(recorded.ops))
        whole = history.whole()
        case.equal(replay.differences(whole, recorded.after), [], "blocks that the replay misses")
        settle = Settle(lab, case, stage)
        jobs = {}
        cuts = 0
        for index, torn, nand in history.cuts():
            cuts += 1
            tag = "%s cut %d %s after %r" % (stage, index, torn, history.ops[index])
            state = nand.key()
            for policy in bl2.POLICIES:
                for hang in (False, True):
                    key = state, policy, hang
                    if key not in jobs:
                        jobs[key] = "%s, BL2 %s%s" % (tag, policy, ", hang" if hang else ""), nand
        done = stage in PROVEN
        futures = {}
        for (_, policy, hang), (tag, nand) in jobs.items():
            if hang and done:
                continue
            futures[lab.pool.submit(settle.follow, tag, nand, policy, hang,
                                    done)] = tag
        for future in concurrent.futures.as_completed(futures):
            try:
                future.result()
            except Failed as e:
                case.check(False, "%s: %s" % (futures[future], e))
        case.note("%d operations, %d cut states, %d start sequences, %d Linux states"
                  % (len(history.ops), cuts, len(futures), settle.states))
        case.check(cuts > 20, "only %d cuts" % cuts)
    return run


def live_cuts(stage):
    def run(lab, case):
        recorded = lab.stage(stage)
        lines = writes(recorded.ops)
        history = replay.Replay(recorded.before, recorded.after, lines)
        attached = int(recorded.get("log.attach"))
        attach = len(writes(recorded.ops[:attached]))
        wanted = []
        for kind in ("erase", "ec", "vid", "data"):
            places = [i for i in range(attach, len(lines)) if history.ops[i].kind == kind]
            if places:
                wanted += [places[0], places[len(places) // 2], places[-1]]
        step, more = SETTINGS[stage]

        def cut(number, index):
            op = history.ops[index]
            torn = ("part", "full", "parity")[number % 3]
            if op.kind == "erase" and torn == "parity":
                torn = "part"
            nth = sum(o.kind == op.kind for o in history.ops[attach:index + 1])
            run = lab.linux(case, recorded.before, recorded.loader, step, "cut-%d" % index,
                            ("uboot_a", "uboot_b", "misc"), healthy=False, whole=True,
                            arm="cut:%s:%d:%s:1" % (op.kind, nth, torn), **more)
            case.check(run.nand.get("dead") == 1, "cut %d did not happen, %s" % (index, run.log))
            same = False
            if writes(run.ops)[:index + 1] != lines[:index + 1]:
                case.note("cut %d: other order of operations" % index)
            else:
                nand = recorded.before.fork()
                for i in range(index):
                    history.apply(nand, i)
                history.apply(nand, index, torn)
                same = case.equal(replay.differences(nand, run.after), [],
                                  "cut %d %s of %r against the replay" % (index, torn, op))
            settle = Settle(lab, case, stage)
            settle.states = 1000 * (index + 1)
            settle.follow("live cut %d" % index, run.after, "newest-crc", False, stage in PROVEN)
            return same

        futures = [lab.pool.submit(cut, *at) for at in enumerate(sorted(set(wanted)))]
        same = sum(future.result() for future in futures)
        case.check(same >= 3, "only %d cuts could be compared" % same)
        case.note("%d live cuts equal to the replay" % same)
    return run


PROVEN = ("committed", "synced", "committed-again")
SETTINGS = {
    "armed": ("auto", {"build": 2}), "committed": ("auto", {}), "sync": ("auto", {"build": 3}),
    "synced": ("auto", {}), "repaired": ("idle", {}), "expired": ("expire", {}),
    "sync-failed": ("idle", {}), "derived": ("idle", {}),
}


def cycles(lab, case):
    nand = lab.first
    loader = lab.id("1a")
    trail = []
    for build in range(2, 7):
        for _ in range(12):
            run = lab.linux(case, nand, loader, "auto", "build-%d" % build,
                            ("uboot_a", "uboot_b", "misc"), build=build, whole=True)
            action = run.get("action")
            trail.append("%s %s" % (lab.name(loader), action))
            if action == "current":
                break
            case.need(action in ("update", "sync", "commit"), "action %s, %s" % (action, run.log))
            nand, attempts = lab.power(case, run.after)
            case.equal(len(attempts), 1, "starts of BL2")
            loader = attempts[-1][1]
        case.equal(lab.name(loader), "%db" % build, "running build")
    pairs = {"%db" % b for b in range(2, 7)} | {"%da" % b for b in range(2, 6)}
    case.check(pairs <= {t.split()[0] for t in trail}, "trail %s" % trail)
    case.note(" → ".join(trail))


def bl2_cut_in_reserve(lab, case):
    armed = lab.stage("armed").after
    counted, _ = lab.power(case, armed)
    page = bytes(counted.block(1).data[:N.PAGE])
    states = []
    for source in (armed, counted):
        for cut in range(3):
            nand = source.fork()
            for peb in N.RESERVES[0][:cut]:
                nand.erase(peb)
            nand.erase_torn(N.RESERVES[0][cut])
            states.append(("erase %d" % cut, nand))
        for torn in ("part", "parity"):
            nand = source.fork()
            for peb in N.RESERVES[0]:
                nand.erase(peb)
            states.append(("erased", nand))
            nand = nand.fork()
            nand.program(1, 0, page, torn)
            states.append(("record " + torn, nand))
    settle = Settle(lab, case, "armed")
    for tag, nand in states:
        for hang in (False, True):
            settle.follow("BL2 cut in " + tag, nand, "newest-crc", hang, False)


def bl2_reserve_faults(lab, case):
    armed = lab.stage("armed").after
    hanging = (lab.id("2b"),)
    for faults in ({"unreadable": (0,)}, {"unreadable": (1,)}, {"unreadable": (1, 2)},
                   {"unwritable": (1,)}, {"unwritable": (1, 2)}, {"unreadable": (0,), "unwritable": (0,)}):
        try:
            _, attempts = lab.power(case, armed, hanging=hanging, **faults)
            case.equal(lab.name(attempts[-1][1]), "1a", "loader with %s" % faults)
        except Failed as e:
            lost = faults == {"unreadable": (0,)}
            case.check(lost, "%s with %s" % (e, faults))
            case.note("lost with %s" % faults)
    for faults in ({"unwritable": (0,)}, {"unwritable": (0, 1, 2)},
                   {"unreadable": (0, 1, 2)}):
        try:
            lab.power(case, armed, hanging=hanging, **faults)
            case.check(False, "the known exposure %s is gone" % faults)
        except Failed:
            case.check(True, "")
            case.note("known exposure, a hanging loader with BL2 reserves %s" % faults)


def reserve_probe(lab, case):
    run = lab.linux(case, lab.first, lab.id("1a"), "auto", allowed=("uboot_b",), build=2,
                    arm="fail:ec:1:none:1000:-2")
    case.check(run.nand.get("fired"), "no error in a program")
    case.equal(run.get("action"), "failed", "action")
    case.check("reserves-not-erased" in (run.get("refused") or ""), "refused %s" % run.get("refused"))
    case.equal(lab.pair(run.after), (TOP, 0x3E), "misc")
    run = lab.linux(case, lab.first, lab.id("1a"), "auto", "erase", allowed=("uboot_b",), build=2,
                    arm="fail:erase:1:none:1000:-2")
    case.check(run.nand.get("fired"), "no error in an erase")
    case.equal(run.get("action"), "failed", "action")
    case.equal(lab.pair(run.after), (TOP, 0x3E), "misc")


def stale_reserve(lab, case):
    armed = lab.stage("armed").after
    counted, _ = lab.power(case, armed)
    run = lab.linux(case, counted, lab.id("2b"), "auto", "commit", ("misc",),
                    arm="fail:erase:1:none:1000:-2")
    case.check(run.nand.get("fired"), "no error in an erase")
    case.equal(run.get("committed"), "b", "committed")
    case.check(not lab.blank(run.after), "the reserve was erased")
    stale = run.after
    nand, attempts = lab.power(case, stale)
    case.equal(lab.name(attempts[0][1]), "2b", "loader with a stale reserve")
    naive = nand.fork()
    where = naive.map()[N.IDS["misc"], 0][0]
    misc = lab.misc(ARMED, SECOND)
    naive.erase(where)
    naive.program(where, 0, N.ec_header(9) + N.vid_header(N.IDS["misc"], 0, 9999))
    naive.program(where, N.PAGE, misc)
    choice = bl2.Bl2().boot(naive)
    raw = naive.read(N.RESERVES[0][0], 0, bl2.READ)
    case.equal((choice.slot, raw[0x365] >> 7), (A, 1), "the trap without the erase")
    run = lab.linux(case, nand, lab.id("2b"), "auto", "sync", ("uboot_a", "misc"), build=3)
    case.equal(run.get("action"), "sync", "action")
    case.check(lab.blank(run.after), "the reserves are not blank at the arm")
    hanging = (lab.id("2a"),)
    nand, attempts = lab.power(case, run.after, hanging=hanging)
    case.equal([lab.name(i) for _, i in attempts], ["2a", "2b"], "starts after the sync")


def unloadable(lab, case):
    armed = lab.stage("armed").after.fork()
    armed.rot(armed.map()[N.IDS["uboot_b"], 2][0], 9)
    nand, attempts = lab.power(case, armed)
    case.equal(attempts, [("b", None), ("a", lab.id("1a"))], "starts")
    run = lab.linux(case, nand, lab.id("1a"), "auto", allowed=("misc", "uboot_b"), build=2)
    case.equal(run.get("settled.guard"), "stable a erased", "guard")
    case.equal(run.get("settled.rejected"), "b", "rejected")
    case.equal(run.get("action"), "update", "action")
    _, attempts = lab.power(case, run.after)
    case.equal([lab.name(i) for _, i in attempts], ["2b"], "starts after the retry")


def refused_by_bl2(lab, case):
    for stage, new, old in (("armed", "2b", "1a"), ("sync", "2a", "2b"), ("armed-again", "3b", "2a")):
        for how in ("hanging", "refused"):
            nand, attempts = lab.power(case, lab.stage(stage).after, **{how: (lab.id(new),)})
            case.equal(len(attempts), 2, "%s starts of %s" % (how, stage))
            case.equal(lab.name(attempts[-1][1]), old, "%s %s" % (how, stage))
            run = lab.linux(case, nand, lab.id(old), "idle", stage + "-" + how, ("misc", "uboot_a"))
            pair = lab.pair(run.after)
            slot = A if new.endswith("a") else B
            case.equal((pair[slot], pair[1 - slot]), (REJECTED, TOP), "misc after " + stage)
            case.check(lab.blank(run.after), "reserves after " + stage)


def failed_sync_twice(lab, case):
    nand = lab.stage("sync").after
    hanging = (lab.id("2a"),)
    for turn in range(3):
        nand, attempts = lab.power(case, nand, hanging=hanging)
        case.equal([lab.name(i) for _, i in attempts], ["2a", "2b"], "starts of turn %d" % turn)
        run = lab.linux(case, nand, lab.id("2b"), "auto", "turn-%d" % turn, ("misc", "uboot_a"), build=3)
        case.equal(run.get("settled.rejected"), "a", "rejected")
        case.equal(run.get("settled.derived"), "true", "derived")
        case.equal(run.get("action"), "sync", "action")
        nand = run.after


def failed_with_uncommitted_system(lab, case):
    for number, system in enumerate(UNCOMMITTED + ({"fail": 2},)):
        nand, _ = lab.power(case, lab.stage("armed").after, hanging=(lab.id("2b"),))
        run = lab.linux(case, nand, lab.id("1a"), "auto", "system-%d" % number, ("misc",), system, build=2)
        case.equal(run.get("settled.guard"), "stable a erased", "guard")
        case.equal(run.get("action"), "os-not-committed", "action")
        case.equal(lab.pair(run.after), (TOP, REJECTED), "misc")


def uncommitted_system(lab, case):
    trial = reach(lab, lab.stage("armed").after, "2b")
    for number, system in enumerate(UNCOMMITTED + ({"fail": 1}, {"slot": "b"})):
        for name, nand, loader in (("stable", lab.first, "1a"), ("trial", trial, "2b")):
            run = lab.linux(case, nand, lab.id(loader), "auto", "%s-%d" % (name, number), (), system, build=2)
            case.equal(run.get("action"), "os-not-committed", "%s action with %s" % (name, system))
            case.equal(run.after.key(), nand.key(), "%s flash with %s" % (name, system))


def mismatches(lab, case):
    other = lab.first.fork()
    peb = N.BL2_BLOCKS[2]
    other.erase(peb)
    other.program(peb, 0, M.BL2[:-N.PAGE] + b"\x01" * N.PAGE)
    units = {
        "bl2-hash": (lab.first, "unsupported-bl2", {"bl2": "%d:%s" % (len(M.BL2), "17" * 32)}),
        "bl2-one-copy": (other, "unsupported-bl2", {}),
    }
    for name in ("scp_b", "mcupm_b"):
        nand = lab.first.fork()
        peb = nand.map()[N.IDS[name], 1][0]
        block = nand.change(peb)
        block.data[N.PAGE + 5] ^= 1
        units[name] = nand, "coprocessor-slots-differ", {}
    for name, (nand, want, more) in units.items():
        run = lab.linux(case, nand, lab.id("1a"), "auto", name, build=2, **more)
        case.equal(run.get("refused"), want, name)
        case.equal(run.after.key(), nand.key(), name + " flash")


def foreign_loader(lab, case):
    stripped = lab.images["1b"].replace(bl2.STAMP, b"No stamp in here")
    nand = lab.base("foreign", b=stripped)
    run = lab.linux(case, nand, lab.id("1a"), "auto", build=2)
    case.equal(run.get("refused"), "slot-holds-a-foreign-loader", "refused")
    case.equal(run.after.key(), nand.key(), "flash")
    run = lab.linux(case, lab.first, "unstamped", "auto", "unstamped", build=2)
    case.equal(run.get("settled.guard"), "none no-build-id", "guard")
    case.equal(run.get("action"), "blocked", "action")
    case.equal(run.after.key(), lab.first.key(), "flash")
    for name, hang, last in (("trial", (), "2b"), ("failed", (lab.id("2b"),), "1a")):
        nand = reach(lab, lab.stage("armed").after, last, hang)
        run = lab.linux(case, nand, "unstamped", "auto", "unstamped-" + name, ("misc",), build=3)
        case.equal(run.get("settled.guard"), "repaired a erased", name + " without an identity")
        case.equal(run.get("action"), "restart", name + " action without an identity")
        case.equal(lab.pair(run.after), (TOP, REJECTED), name + " misc without an identity")
        _, attempts = lab.power(case, run.after)
        case.equal([lab.name(i) for _, i in attempts], ["1a"], name + " loader after the repair")


def odd_records(lab, case):
    records = {
        "zero-pair": (lab.misc(0, 0), "none misc-record"),
        "equal-pair": (lab.misc(TOP, TOP), "none misc-record"),
        "no-magic": (lab.misc(magic=b"\xff" * 4), "none misc-record"),
        "not-successful": (lab.misc(0x3F, 0x3E), "none misc-record"),
        "top-elsewhere": (lab.misc(SECOND, TOP), "none top-not-running"),
    }
    for name, (misc, want) in records.items():
        nand = lab.base("record-" + name, misc=misc)
        started, attempts = lab.power(case, nand)
        case.check(attempts[-1][1] in (lab.id("1a"), lab.id("1b")), "%s starts" % name)
        run = lab.linux(case, started, lab.id("1a"), "auto", name, build=2)
        guard = run.get("settled.guard")
        case.check(guard.startswith("none "), "%s guard %s" % (name, guard))
        case.equal(run.get("action"), "blocked", name + " action")
        case.equal(run.after.key(), started.key(), name + " flash")
        case.note("%s: %s" % (name, guard))


def lost_record_in_sync(lab, case):
    sync = lab.stage("sync").after.fork()
    sync.rot(sync.map()[N.IDS["misc"], 0][0], 1)
    for hanging in ((), (lab.id("2a"),)):
        try:
            _, attempts = lab.power(case, sync, hanging=hanging)
            case.note("misc unreadable, hanging %s: %s" % (
                [lab.name(i) for i in hanging], [lab.name(i) for _, i in attempts]))
            case.check(True, "")
        except Failed as e:
            case.check(False, str(e))
    nand, _ = lab.power(case, sync)
    run = lab.linux(case, nand, lab.id("2a"), "auto", build=3)
    case.check(run.get("settled.guard").startswith("none misc"), "guard %s" % run.get("settled.guard"))
    case.equal(run.get("action"), "blocked", "action")


def bad_images(lab, case):
    committed = lab.stage("committed").after
    for trial, nand, loader, volume in (("b", lab.first, "1a", "uboot_b"),
                                        ("a", committed, "2b", "uboot_a")):
        run = lab.linux(case, nand, lab.id(loader), "images", trial, (volume, "misc"), trial=trial,
                        limit=1500)
        images = {k[6:]: v[-1] for k, v in run.facts.items() if k.startswith("image.")}
        case.equal(images.pop("good", None), "OK", "good image for " + trial)
        case.check(len(images) >= (28 if trial == "a" else 25), "only %d images" % len(images))
        for name, result in images.items():
            case.equal(result, "E1", "LEB 0 of %s with %s" % (trial, name))
            case.equal(run.get("arm." + name), "E1", "arm %s with %s" % (trial, name))
        order = {k: v[-1] for k, v in run.facts.items() if k.startswith(("order.", "again."))}
        case.equal(len(order), 15, "steps in another order")
        case.equal(run.get("hole"), "E1" if trial == "a" else "OK", "a hole in the payload in " + trial)
        for name, result in order.items():
            want = "true" if name == "order.same" else "E1"
            if name.startswith("again.") or (name == "order.short" and trial == "b"):
                want = "OK"
            case.equal(result, want, name + " in " + trial)
        case.note("%d bad images refused for uboot_%s" % (len(images), trial))


def sweeps(lab, case):
    armed = lab.stage("armed").after
    committed = lab.stage("committed").after
    trial = reach(lab, armed, "2b")
    failed = reach(lab, armed, "1a", (lab.id("2b"),))
    a, b = "%02x" % ARMED, "%02x" % SECOND
    repair_a = "%02x%02x" % (TOP, REJECTED)
    commit_b = "%02x%02x" % (SECOND, TOP)
    states = [
        ("stable-a", lab.first, "1a", "stable a", {}, "b", b + a, b + a, True),
        ("stable-b", committed, "2b", "stable b", {}, "a", a + b, a + b, True),
        ("armed", lab.first, "1a", "armed b", {"armed": 1}, None, repair_a, None, False),
        ("trial", trial, "2b", "trial b", {}, None, repair_a + "," + commit_b, None, False),
        ("failed", failed, "1a", "failed b", {}, None, repair_a, None, False),
        ("unproven", failed, "5b", "unproven b", {}, None, repair_a, None, False),
        ("no-id", lab.first, "unstamped", "none no-build-id", {}, None, "", None, False),
        ("another-id", lab.first, "5b", "none top-not-running", {}, None, "", None, False),
    ]
    jobs = [state + ({},) for state in states]
    jobs += [("stable-%s-%d" % (s["reason"], s.get("trial", 0)), lab.first, "1a", None, {}, None,
              "", b + a, True, s) for s in UNCOMMITTED]
    jobs += [("trial-%s-%d" % (s["reason"], s.get("trial", 0)), trial, "2b", None, {}, None,
              repair_a, None, False, s) for s in UNCOMMITTED]
    futures = [lab.pool.submit(sweep, lab, case, *job) for job in jobs]
    for future in futures:
        future.result()


def sweep(lab, case, name, nand, loader, guard, more, open_slot, allowed, arm, erase, system):
    loader = loader if loader == "unstamped" else lab.id(loader)
    if arm:
        more = dict(more, arm_pair=arm)
    opened = "uboot_" + open_slot if open_slot else None
    volumes = (opened,) if opened else ()
    changes = ("unmap", "erase", "late-change", "late-unmap", "late-erase")
    if open_slot == "b":
        changes += ("change",)
    if name == "armed":
        volumes = ("misc",)
    settings = dict(more, pairs=allowed) if allowed else more
    run = lab.linux(case, nand, loader, "sweep", name, volumes, system, limit=600, whole=True,
                    **settings)
    if guard:
        case.check(guard in run.get("guard") or name == "armed", "%s guard %s" % (name, run.get("guard")))
    for fact, values in run.facts.items():
        value = values[-1]
        if fact.startswith("trigger."):
            good = value == "OK" if fact == "trigger.valid" and erase else value in ("E1", "E22", "error short")
        elif fact == "misc.arm-before-the-erase" or re.match(r"misc\.pair\.|misc\.\w+\.", fact):
            good = value in ("E1", "E22")
        elif fact == "misc.pairs":
            refused, _, tried = value.partition(" of ")
            good = refused == tried and int(tried) >= 570
        elif fact == "misc.same":
            good = value == "true"
        elif fact.startswith("mtd."):
            good = re.fullmatch(r"E\d+", value)
        elif fact.startswith("op."):
            _, volume, what = fact.split(".")
            if volume == opened and what in changes:
                good = value == "OK"
            elif what in ("change", "unmap", "erase", "update", "change-empty") or what in changes:
                good = value in REFUSED
            else:
                good = re.fullmatch(r"E\d+", value)
        else:
            continue
        case.check(good, "%s: %s is %s" % (name, fact, value))
    case.check(sum(f.startswith("op.") for f in run.facts) >= 130, name + ": operations are missing")
    case.check(sum(f.startswith("mtd.") for f in run.facts) >= 50, name + ": partitions are missing")
    if name != "armed" and not open_slot:
        expected = nand.fork()
        if erase:
            for blocks in N.RESERVES:
                for peb in blocks:
                    expected.erase(peb)
        case.equal(run.after.key(), expected.key(), name + " flash")


def two_records(lab):
    recorded = lab.stage("armed")
    history = replay.Replay(recorded.before, recorded.after, writes(recorded.ops))
    cut = [nand for index, torn, nand in history.cuts()
           if torn == "parity" and history.ops[index].kind == "data"
           and history.ops[index].volume == N.IDS["misc"]][-1]
    attempts = bl2.Bl2("newest").start(cut)
    if [lab.name(loader) for _, loader in attempts] != ["2b"]:
        raise Failed("the cut does not start the new loader: %s" % attempts)
    return cut


def deadline(lab, case):
    clock = "-icount shift=auto,sleep=off"
    armed = lab.stage("armed").after
    trial = reach(lab, armed, "2b")
    failed = reach(lab, armed, "1a", (lab.id("2b"),))
    lost = lab.base("no-volume", b="2b", misc=lab.misc(SECOND, ARMED), renamed={"uboot_b": "other_b"})
    worn = trial.fork()
    worn.rot(worn.map()[N.IDS["misc"], 0][0], 40)
    for name, nand, loader, step, fires in (
            ("worn-record", worn, "2b", "wait", True), ("trial", trial, "2b", "wait-only", True), ("unproven", failed, "5b", "wait-only", True),
            ("no-id", trial, "unstamped", "wait-only", True), ("no-volume", lost, "2b", "wait-only", True),
            ("other-volume", lost, "1a", "wait-only", False),
            ("two-records", two_records(lab), "2b", "wait", True),
            ("one-record", lab.base("top-b", misc=lab.misc(SECOND, TOP)), "1a", "wait", False),
            ("repaired", failed, "5b", "wait", True), ("stable", lab.first, "1a", "wait", False),
            ("committed", trial, "2b", "auto-wait", False), ("failed", failed, "1a", "wait", False)):
        if loader != "unstamped":
            loader = lab.id(loader)
        with lab.slots:
            run = lab.machine.boot("deadline-" + name, nand, loader, step, clock=clock,
                                   limit=1500)
        case.boots += 1
        message = any("was not committed in 900 s" in line for line in run.kernel)
        case.equal(message, fires, name + " restart message")
        case.equal(run.get("waited"), None if fires else "1200", name + " wait")
        if name in ("two-records", "one-record"):
            case.equal(run.get("guard"), "none top-not-running", name + " guard")
        if name in ("no-volume", "other-volume"):
            case.equal(run.after.key(), nand.key(), name + " flash")
        elif fires:
            if step == "wait-only":
                case.equal(run.after.key(), nand.key(), name + " flash")
            policy = "newest" if name == "two-records" else "newest-crc"
            again, attempts = lab.power(case, run.after, policy)
            case.equal(lab.name(attempts[-1][1]), "1a", name + " loader after the restart")
            if name == "two-records":
                run = lab.linux(case, again, attempts[-1][1], "idle", name + "-again")
                case.equal(run.status("guard")[:8], "stable a", name + " guard after the restart")


def worn_record(lab, case):
    def worn(nand):
        out = nand.fork()
        out.rot(out.map()[N.IDS["misc"], 0][0], 40)
        return out

    trial = reach(lab, worn(lab.stage("armed").after), "2b")
    for name, nand, loader, guard, action in (
            ("stable", worn(lab.first), "1a", "stable a", "failed"), ("trial", trial, "2b", "trial b", "failed"),
            ("failed", reach(lab, trial, "1a"), "1a", "failed b", "blocked")):
        run = lab.linux(case, nand, lab.id(loader), "auto", name, ("uboot_b",), build=2)
        case.equal(run.get("guard"), guard, name + " guard")
        case.equal(run.get("action"), action, name + " action")
        _, attempts = lab.power(case, run.after)
        case.equal(lab.name(attempts[-1][1]), "1a", name + " loader after a restart")
        misc = nand.map()[N.IDS["misc"], 0]
        case.equal(run.after.map()[N.IDS["misc"], 0], misc, name + " misc")


def eio(lab, case):
    for kind, nth, volume in (("data", 20, 1), ("vid", 2, 1), ("ec", 2, -1), ("erase", 2, 1)):
        run = lab.linux(case, lab.first, lab.id("1a"), "auto", kind, ("uboot_b", "misc"), build=2,
                        arm="fail:%s:%d:part:1:%d" % (kind, nth, volume), healthy=False)
        case.check(run.get("end") == "ok", "%s end %s" % (kind, run.get("end")))
        case.equal(run.nand.get("fired"), 1, kind + " errors")
        action = run.get("action")
        case.note("%s error: %s %s" % (kind, action, run.get("refused") or ""))
        case.check(action in ("update", "failed"), "%s action %s" % (kind, action))
        settle = Settle(lab, case, "armed")
        settle.states = 1000 * nth
        for hang in (False, True):
            settle.follow("after an error in " + kind, run.after, "newest-crc", hang, False)


CASES = {
    "cycles": cycles, "bad-images": bad_images, "sweeps": sweeps, "deadline": deadline,
    "mismatches": mismatches, "foreign-loader": foreign_loader, "odd-records": odd_records,
    "uncommitted-system": uncommitted_system,
    "failed-with-uncommitted-system": failed_with_uncommitted_system,
    "unloadable": unloadable, "refused-by-bl2": refused_by_bl2, "failed-sync-twice": failed_sync_twice,
    "stale-reserve": stale_reserve, "reserve-probe": reserve_probe,
    "bl2-cut-in-reserve": bl2_cut_in_reserve, "bl2-reserve-faults": bl2_reserve_faults,
    "lost-record-in-sync": lost_record_in_sync, "worn-record": worn_record,
    "write-errors": eio,
}
for _name in SETTINGS:
    CASES["live-cuts-" + _name] = live_cuts(_name)
for _name in ("armed", "committed", "sync", "synced", "repaired", "expired", "sync-failed", "derived"):
    CASES["matrix-" + _name] = matrix(_name)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--guest", required=True)
    parser.add_argument("--images", required=True)
    parser.add_argument("-j", "--jobs", type=int, default=2)
    parser.add_argument("--only", default="")
    parser.add_argument("--list", action="store_true")
    options = parser.parse_args()
    names = [name for name in CASES if re.search(options.only, name)]
    if options.list:
        print("\n".join(names))
        return 0
    lab = Lab(options)
    results = []
    for name in names:
        case = Case(name)
        began = time.time()
        try:
            CASES[name](lab, case)
        except Failed as e:
            case.failures.append(str(e))
        except Exception:
            case.failures.append(traceback.format_exc())
        results.append({"case": name, "checks": case.checks, "boots": case.boots, "notes": case.notes,
                        "failures": case.failures, "seconds": round(time.time() - began)})
        print("%s %s: %d checks, %d boots, %d s" % (
            "FAIL" if case.failures else "PASS", name, case.checks, case.boots, time.time() - began),
            flush=True)
        for note in case.notes[:12]:
            print("     " + note, flush=True)
        for failure in case.failures[:8]:
            print("     ! " + failure, flush=True)
        with open(os.path.join(OUT, "results.json"), "w") as f:
            json.dump(results, f, indent=1)
    failed = [r["case"] for r in results if r["failures"]]
    print("%d cases, %d failed, %d checks, %d boots" % (
        len(results), len(failed), sum(r["checks"] for r in results), lab.machine.count))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

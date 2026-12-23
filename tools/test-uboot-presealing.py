#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
import hashlib
import importlib.util
import re
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / "uboot-ota-qemu"))

import bl2
import fdt
import nand

TOOL = HERE / "uboot-presealing.py"
PROBE = HERE / "uboot-presealing-probe.sh"
VECTOR = HERE.parent / "bootctl/src/uboot_stamp.txt"
FULL = "376f67abac5b3027" + "5" * 48
passed = 0


def check(name, good, detail=""):
    global passed
    if not good:
        sys.exit("FAIL %s\n%s" % (name, detail))
    passed += 1
    print("ok   " + name)


def module():
    spec = importlib.util.spec_from_file_location("presealing", TOOL)
    found = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(found)
    return found


def run(*args):
    return subprocess.run([sys.executable, "-IB", TOOL, *map(str, args)], capture_output=True, text=True)


def stamp(slot, sequence, build):
    return bl2.STAMP + struct.pack("<I", sequence) + slot.encode() + b"test".ljust(11, b"\0") + build


def loader(slot, sequence, seed):
    code = bytearray(bytes([seed]) * 60000)
    struct.pack_into("<I", code, 0, 0x14000000 | 32)
    code[4090:4096] = bytes(6)
    code[4096:4160] = stamp(slot, sequence, hashlib.sha256(bytes([ord(slot), sequence, seed])).digest())
    return bytes(code)


def fit(payload):
    word = lambda value: struct.pack(">I", value)
    root, images, kernel, digest, configurations, configuration = map(
        fdt.Node, ("", "images", "kernel-1", "hash-1", "configurations", "conf-1"))
    digest.props = {"value": hashlib.sha256(payload).digest(), "algo": b"sha256\0"}
    kernel.props = {"data": payload, "arch": b"arm64\0", "compression": b"none\0",
                    "load": word(bl2.LOAD), "entry": word(bl2.LOAD)}
    kernel.children = {"hash-1": digest}
    images.children = {"kernel-1": kernel}
    configuration.props = {"kernel": b"kernel-1\0", "anti-rollback-version": word(2)}
    configurations.props = {"default": b"conf-1\0"}
    configurations.children = {"conf-1": configuration}
    root.children = {"images": images, "configurations": configurations}
    return fdt.flatten(root).ljust(4 * nand.LEB, b"\0")


def misc(a, b):
    raw = bytearray(b"\xa5" * 2048 + b"\xff" * (nand.LEB - 2048))
    raw[bl2.RECORD:bl2.READ] = bl2.MAGIC + bytes([1, a, b, 0])
    return bytes(raw)


def block(volume, lnum, data, sqnum=7):
    return nand.ec_header(3) + nand.vid_header(volume, lnum, sqnum) + data


def vid_line(volume, copy=0):
    raw = bytearray(nand.vid_header(volume, 0, 9)[:64])
    raw[6] = copy
    return raw.hex()


class Fake:
    def __init__(self, root):
        self.root = root

    def put(self, path, data):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data if isinstance(data, bytes) else data.encode())

    def fill(self, images, record, running, guard):
        names = ("brhgptlk_0", "reserve_0", "brhgptlk_1", "reserve_1", "brhgptlk_2", "reserve_2", "brhgptlk_3", "ubi0")
        places = (0, 0x40000, 0x100000, 0x140000, 0x200000, 0x240000, 0x300000, 0x340000)
        for n, (name, at) in enumerate(zip(names, places)):
            size = 0x1FAC0000 if n == 7 else 0xC0000 if n % 2 else 0x40000
            for key, text in (("name", name), ("offset", at), ("size", size), ("flags", "0x400" if n == 7 else "0x0")):
                self.put("mtd/mtd%d/%s" % (n, key), "%s\n" % text)
            if n < 7:
                self.put("dev/mtd%d" % n, b"\xff" * size if n % 2 else b"BL2" * 87381 + b"\0")
        self.put("dev/mtd7", block(6, 0, record) + block(0, 0, images[0][:nand.LEB]) + block(7, 0, b"\xff" * nand.LEB)
                 + block(16, 0, b"\xff" * nand.LEB))
        self.put("ubi/ubi0/ro_mode", "0\n")
        self.put("ubi/opendot_uboot", guard + "\n")
        for n, (name, lebs) in enumerate(nand.VOLUMES):
            for key, text in (("name", name), ("type", "dynamic"), ("reserved_ebs", lebs)):
                self.put("ubi/ubi0/ubi0_%d/%s" % (n, key), "%s\n" % text)
            self.put("dev/ubi0_%d" % n, images[n] if n < 2 else record if n == 6 else b"same")
        self.put("proc/version", "Linux version 6.12.120 #1\n")
        self.put("proc/uptime", "123.45 67.89\n")
        self.put("proc/sys/kernel/osrelease", "6.12.120\n")
        self.put("proc/sys/kernel/random/boot_id", "89abcdef-0123-4567-89ab-cdef01234567\n")
        self.put("tree/chosen/opendot,uboot-build", running + "\0")
        self.put("tree/chosen/opendot,slot", "a\0")
        self.put("tree/chosen/opendot,boot-reason", "normal\0")
        self.put("tree/chosen/opendot,trial", bytes(4))

    def probe(self, out):
        text = PROBE.read_text()
        for old, new in (("/proc/device-tree", "tree"), ("/proc/", "proc/"), ("/sys/class/", ""), ("/dev/null", "@null"), ("/dev/", "dev/"),
                         ("@null", "/dev/null"), ("2027", "4")):
            assert old in text
            text = text.replace(old, new)
        (self.root / "probe.sh").write_text(text)
        return subprocess.run(["busybox", "sh", "probe.sh", str(out)], cwd=self.root, capture_output=True, text=True)


def facts(slots, running, guard, record, reserve="ff" * 8, vids=(), magic=None):
    lines = ["probe 1", "boot 00000000", "uptime 100", "until 140", "kernel 6.12.120 0a0b0c0d", "chosen.uboot-build " + slots[running][1], "guard " + guard]
    names = ("brhgptlk_0", "reserve_0", "brhgptlk_1", "reserve_1", "brhgptlk_2", "reserve_2", "brhgptlk_3", "ubi0")
    places = (0, 0x40000, 0x100000, 0x140000, 0x200000, 0x240000, 0x300000, 0x340000)
    for n in range(8):
        size = 0x1FAC0000 if n == 7 else 0xC0000 if n % 2 else 0x40000
        lines.append("mtd.%d %s %d %d %s" % (n, names[n], places[n], size, "0x400" if n == 7 else "0x0"))
    lines += ["bl2.%d %s" % (n, FULL) for n in range(4)]
    lines += ["unit 0123abcd", "ubi.ro 0"]
    lines += ["reserve.0 " + reserve, "reserve.1 " + "ff" * 8, "reserve.2 " + "ff" * 8]
    lines += ["volume.%d %s dynamic %d" % (n, name, lebs) for n, (name, lebs) in enumerate(nand.VOLUMES)]
    lines.append("misc " + ((magic or bl2.MAGIC) + bytes([1]) + bytes.fromhex(record) + b"\0").hex())
    for name in ("tee1", "tee2", "mcupm_a", "mcupm_b", "scp_a", "scp_b"):
        lines.append("sha.%s %s" % (name, "7" * 64))
    for slot in "ab":
        if slots[slot]:
            sequence, build, sha = slots[slot]
            lines += ["sha.uboot_%s %s" % (slot, sha), "stamp.%s %s" % (slot, stamp(slot, sequence, bytes.fromhex(build)).hex())]
        else:
            lines.append("sha.uboot_%s %s" % (slot, "0" * 64))
    lines += ["vid.%d %s" % (n, line) for n, line in enumerate(vids)]
    return "\n".join(lines + ["end"]) + "\n"


def build(slot, sequence, kind="good"):
    name = "%s%d%s" % (slot, sequence, kind)
    return sequence, hashlib.sha256(name.encode()).hexdigest(), hashlib.sha256(name.encode() + b"x").hexdigest()


def session():
    a1, b1, a2, b2, b3 = build("a", 1), build("b", 1), build("a", 2), build("b", 2), build("b", 3)
    hangs, bad = build("b", 2, "hang"), build("b", 2, "bad")
    good = {"a": a1, "b": b1}
    second = {"a": a1, "b": b2}
    used = lambda pair: (bl2.MAGIC + bytes([1]) + bytes.fromhex(pair) + b"\0").hex()
    probes = {
        "h1-unit": facts(good, "a", "none top-not-running", "8f3e"),
        "h2-baseline": facts(good, "a", "stable a", "8f3e"),
        "h3-erased": facts(good, "a", "stable a erased", "8f3e"),
        "h4-copied-misc": facts(second, "b", "stable b", "8e8f", vids=[vid_line(6, 1), vid_line(1)]),
        "h4-copied-uboot": facts(second, "b", "stable b", "8e8f", vids=[vid_line(6), vid_line(1, 1)]),
        "h4-newer-behind": facts(second, "b", "trial b", "8e1f"),
        "h4-newer-in-front": facts(second, "a", "stable a erased", "8f0e"),
        "h4-blank-newer": facts(second, "b", "stable b", "8e8f"),
        "h5-trial-b": facts(second, "b", "trial b", "8e1f", used("8e0f")),
        "h5-committed-b": facts(second, "b", "stable b erased", "8e8f"),
        "h6-hang": facts({"a": a1, "b": hangs}, "a", "stable a erased", "8f0e"),
        "h6-unloadable": facts({"a": a1, "b": bad}, "a", "stable a erased", "8f0e"),
        "h6-late": facts(second, "b", "trial b", "8e1f", used("8e0f")).replace("until 140", "until 830"),
        "h6-unconfirmed": facts(second, "a", "stable a", "8f0e"),
        "h6-late-kernel": facts(second, "b", "trial b", "8e1f", used("8e0f")).replace("until 140", "until 870"),
        "h6-unconfirmed-kernel": facts(second, "a", "stable a erased", "8f0e"),
        "h7-trial-a": facts({"a": a2, "b": b2}, "a", "trial a", "1f8e", used("0f8e")),
        "h7-committed-a": facts({"a": a2, "b": b2}, "a", "stable a", "8f8e"),
        "h7-failed-a": facts({"a": a2, "b": b2}, "b", "stable b erased", "0e8f"),
        "h7-default-record": facts({"a": None, "b": b2}, "b", "none misc-record", "ffff", used("002e"), magic=bytes(4)),
        "h7-both-zero": facts({"a": a2, "b": b2}, "a", "none misc-record", "0000"),
        "h8-first-b": facts({"a": a1, "b": b2}, "b", "stable b", "8e8f"),
        "h8-synced-a": facts({"a": a2, "b": b2}, "a", "stable a", "8f8e"),
        "h8-second-b": facts({"a": a2, "b": b3}, "b", "stable b", "8e8f"),
        "h8-cut-at-arm": facts({"a": a2, "b": b3}, "a", "stable a erased", "8f0e"),
        "h8-cut-at-commit": facts({"a": a2, "b": b3}, "b", "stable b", "8e8f"),
        "final": facts({"a": a2, "b": b3}, "b", "stable b", "8e8f"),
    }
    return {name: at_boot(text, n) for n, (name, text) in enumerate(probes.items())}


def at_boot(text, n):
    return text.replace("boot 00000000", "boot %08x" % (n + 1))


def judge(folder):
    done = run("check", folder)
    return done, {line.split()[2]: line.split()[0] for line in done.stdout.splitlines() if line.startswith(("PASS", "FAIL", "OPEN"))}


def main():
    with tempfile.TemporaryDirectory() as name:
        dir = Path(name)

        raw = loader("b", 2, 0x41)
        (dir / "raw").write_bytes(raw)
        done = run("hang", dir / "raw", dir / "hang")
        changed = (dir / "hang").read_bytes()
        check("only the instruction behind the entry branch hangs", done.returncode == 0
              and changed[128:132] == b"\0\0\0\x14" and changed[:128] == raw[:128] and changed[132:] == raw[132:], done.stderr)
        check("a hanging build is not changed again", run("hang", dir / "hang", dir / "x").returncode != 0)
        (dir / "zero").write_bytes(bytes(4096))
        check("a file without a branch is refused", run("hang", dir / "zero", dir / "x").returncode != 0)

        image = fit(raw)
        check("the test FIT loads", bl2.loadable(image) not in (None, "unstamped"))
        (dir / "fit").write_bytes(image)
        done = run("broken", dir / "fit", dir / "broken")
        changed = (dir / "broken").read_bytes()
        check("a broken FIT differs in one byte and does not load", done.returncode == 0
              and sum(a != b for a, b in zip(image, changed)) == 1 and bl2.loadable(changed) is None, done.stderr)
        check("a broken FIT is not broken again", run("broken", dir / "broken", dir / "x").returncode != 0)
        check("an existing file is kept", run("broken", dir / "fit", dir / "raw").returncode != 0 and (dir / "raw").read_bytes() == raw)

        old = block(6, 0, misc(0x8F, 0x8E))
        (dir / "peb").write_bytes(old)
        done = run("block", dir / "peb", dir / "new", "--record", "8e1f", "--sqnum", 5, "--copy")
        new = (dir / "new").read_bytes()
        vid = nand.Vid(new[2048:2112])
        check("a copied block of misc is valid UBI", done.returncode == 0 and vid.copy == 1 and vid.sqnum == 12
              and vid.data_size == 2048 and nand.crc(new[4096:4096 + 2048]) == vid.data_crc
              and struct.unpack_from(">I", new, 2108)[0] == nand.crc(new[2048:2108]), done.stderr)
        check("only the record and the volume header change", new[:2048] == old[:2048]
              and [i for i in range(4096, len(old)) if old[i] != new[i]] == [4096 + 0x365, 4096 + 0x366])
        run("block", dir / "peb", dir / "blank", "--sqnum", 5, "--copy", "--blank")
        new = (dir / "blank").read_bytes()
        check("a blank block keeps the checksum of the missing data",
              new[4096:] == b"\xff" * nand.LEB and nand.Vid(new[2048:2112]).data_crc == nand.crc(old[4096:6144]))
        run("block", dir / "peb", dir / "none", "--record", "none")
        check("the record can be removed", not bl2.valid((dir / "none").read_bytes()[4096:]))
        for what, data, options in (
                ("a volume that must not change", block(2, 0, bytes(nand.LEB)), ()),
                ("a block without UBI headers", bytes(nand.PEB), ()),
                ("a record in uboot_a", block(0, 0, bytes(nand.LEB)), ("--record", "8f8e")),
                ("a blank block without the copy flag", old, ("--blank",)),
                ("a malformed record", old, ("--record", "8F8E"))):
            (dir / "bad").write_bytes(data)
            check("refused: " + what, run("block", dir / "bad", dir / "x", *options).returncode != 0 and not (dir / "x").exists())

        blank = "ff" * 8
        for regions, text in (
                (("0041424201 8e1f 00".replace(" ", ""), blank, blank, blank), "starts b\nrecord from misc or the default\nwrites 00414242018e0f00\n"),
                (("00414242011f8e00", "00414242018e0f00", blank, blank), "starts a\nrecord from reserve_0\nwrites 00414242018e0000\n"),
                (("unreadable", blank, blank, blank), "starts a\nrecord from misc or the default\nwrites 00414242012f3e00\n")):
            done = run("select", *regions)
            check("BL2 with " + " ".join(regions), done.stdout == text, done.stdout + done.stderr)

        fake = Fake(dir / "device")
        raw_stamp, sequence, slot, _, build_id = VECTOR.read_text().split()
        read = module().Stamp(raw_stamp)
        check("the stamp is read as in the shared example", (str(read.sequence), read.slot, read.id) == (sequence, slot, build_id))
        check("the test writes stamps as in the shared example",
              stamp(slot, int(sequence), bytes.fromhex(build_id))[:21].hex() == raw_stamp[:42])
        images = [fit(loader("a", 1, 0x42)), fit(raw)]
        running = hashlib.sha256(bytes([ord("a"), 1, 0x42])).hexdigest()
        fake.fill(images, misc(0x8F, 0x3E), running, "stable a")
        done = fake.probe(dir / "probe")
        text = (dir / "probe").read_text() if (dir / "probe").exists() else ""
        check("the probe finishes", done.returncode == 0 and text.endswith("end\n"), done.stderr + text)
        held = dict(line.partition(" ")[::2] for line in text.splitlines())
        check("the probe reads the record", held["misc"] == "00414242018f3e00" and held["reserve.2"] == blank, text)
        check("the probe finds both stamps", held.get("stamp.a", "")[64:] == running and held.get("stamp.b", "")[:64] == raw[4096:4128].hex(), text)
        check("the probe names the boot and the kernel", (held["boot"], held["uptime"], held["kernel"])
              == ("89abcdef", "123", "6.12.120 " + hashlib.sha256(b"Linux version 6.12.120 #1\n").hexdigest()[:8]), text)
        check("the probe hashes whole volumes", held["sha.uboot_b"] == hashlib.sha256(image).hexdigest())
        check("the probe lists only blocks of misc and U-Boot", [k for k in held if k.startswith("vid.")] == ["vid.0", "vid.1"], text)
        check("the probe does not overwrite", fake.probe(dir / "probe").returncode != 0)
        good = dir / "one"
        good.mkdir()
        for old_sha in {held["bl2.0"]}:
            text = text.replace(old_sha, FULL)
        (good / "h2-baseline").write_text(text)
        done, states = judge(good)
        check("a real probe can be judged", states.get("h2-baseline") == "PASS" and "DO NOT CLOSE" in done.stderr, done.stdout + done.stderr)

        folder = dir / "all"
        folder.mkdir()
        done, states = judge(folder)
        check("without probes every check is open", set(states.values()) == {"OPEN"} and done.returncode != 0)
        full = session()
        for key, text in full.items():
            (folder / key).write_text(text)
        done, states = judge(folder)
        check("a complete session passes", done.returncode == 0 and set(states) == set(full) and set(states.values()) == {"PASS"},
              done.stdout + done.stderr)
        for key, text in full.items():
            (folder / key).unlink()
            check("open without " + key, run("check", folder).returncode != 0)
            for what, bad in (("cut", text[:-4]), ("another BL2", text.replace(FULL, "3" * 64)),
                              ("a static volume", text.replace("misc dynamic", "misc static")),
                              ("unequal coprocessor images", text.replace("sha.scp_b 7", "sha.scp_b 8")),
                              ("a read-only UBI", text.replace("ubi.ro 0", "ubi.ro 1") if key != "h1-unit" else text[:-4]),
                              ("another kernel", text.replace("0a0b0c0d", "0a0b0c0e") if key not in ("h1-unit", "h2-baseline") else text[:-4]),
                              ("no boot", re.sub("boot [0-9a-f]{8}\n", "", text)),
                              ("another unit", text.replace("unit 0123", "unit 0124") if key != "h1-unit" else text[:-4]),
                              ("unequal TEE images", text.replace("sha.tee2 7", "sha.tee2 8")),
                              ("a changed TEE", text.replace("sha.tee1 7", "sha.tee1 8").replace("sha.tee2 7", "sha.tee2 8") if key != "h1-unit" else text[:-4])):
                (folder / key).write_text(bad)
                done, states = judge(folder)
                check("%s fails with %s" % (key, what), done.returncode != 0 and states[key] == "FAIL", done.stdout)
            (folder / key).write_text(text)
        order = list(full)
        for key, other in (("h3-erased", "h2-baseline"), ("h5-trial-b", "h2-baseline"), ("h5-committed-b", "h5-trial-b"),
                           ("h6-hang", "h2-baseline"), ("h6-unloadable", "h6-hang"), ("h7-trial-a", "h7-committed-a"),
                           ("h6-unconfirmed", "h6-hang"), ("h6-unconfirmed", "h6-unconfirmed-kernel"),
                           ("h6-unconfirmed-kernel", "h6-unconfirmed"), ("h6-late", "h5-trial-b"), ("h6-late", "h6-late-kernel"),
                           ("h6-late-kernel", "h5-trial-b"), ("h6-late-kernel", "h6-late"),
                           ("h7-failed-a", "h7-committed-a"), ("h7-default-record", "h7-both-zero"),
                           ("h7-both-zero", "h7-default-record"), ("h4-blank-newer", "h2-baseline"),
                           ("h4-copied-misc", "h4-copied-uboot"), ("h8-second-b", "h8-first-b"), ("h8-cut-at-arm", "h5-trial-b"),
                           ("final", "h2-baseline"), ("final", "h6-hang"), ("final", "h7-failed-a"), ("final", "h7-trial-a")):
            own = "boot %08x" % (order.index(key) + 1)
            (folder / key).write_text(re.sub("boot [0-9a-f]{8}", own, full[other]))
            done, states = judge(folder)
            check("%s is not shown by %s" % (key, other), states[key] == "FAIL", done.stdout)
            (folder / key).write_text(full[key])
        for key, other in (("h5-committed-b", "h4-blank-newer"), ("h8-first-b", "h5-committed-b"), ("h8-cut-at-commit", "h8-second-b"),
                           ("final", "h8-cut-at-commit"), ("h2-baseline", "h1-unit")):
            (folder / key).write_text(full[other] if key != "h2-baseline" else at_boot(full[key].replace("boot 00000002", "boot 00000000"), 0))
            done, states = judge(folder)
            check("%s and %s must be two boots" % (key, other), states[key] == states[other] == "FAIL", done.stdout)
            (folder / key).write_text(full[key])
        (folder / "h3-erased").write_text(full["h3-erased"].replace("boot 00000003", "boot 00000002"))
        done, states = judge(folder)
        check("the reserves may be erased in the boot of the baseline", done.returncode == 0, done.stdout)
        (folder / "h3-erased").write_text(full["h3-erased"])
        (folder / "h5-trial-b").write_text(full["h5-trial-b"].replace("uptime 100", "uptime 900"))
        check("a trial past its limit fails", judge(folder)[1]["h5-trial-b"] == "FAIL")
        (folder / "h5-trial-b").write_text(full["h5-trial-b"])
        unproven = facts({"a": build("a", 9), "b": build("b", 3)}, "b", "stable b", "8e8f")
        (folder / "final").write_text(at_boot(unproven, 99))
        done, states = judge(folder)
        check("a loader that never ran in its slot must not stay", states["final"] == "FAIL" and "uboot_a is not a build" in done.stdout, done.stdout)
    print("PASS: %d checks" % passed)


main()

#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
import argparse
import os
import re
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "uboot-ota-qemu"))

import bl2
import nand

PREFIX = "376f67abac5b3027"
SELF = struct.pack("<I", 0x14000000)
PARTS = {
    0: ("brhgptlk_0", 0x000000, 0x40000), 1: ("reserve_0", 0x040000, 0xC0000),
    2: ("brhgptlk_1", 0x100000, 0x40000), 3: ("reserve_1", 0x140000, 0xC0000),
    4: ("brhgptlk_2", 0x200000, 0x40000), 5: ("reserve_2", 0x240000, 0xC0000),
    6: ("brhgptlk_3", 0x300000, 0x40000), 7: ("ubi0", 0x340000, 0x1FAC0000),
}
BLANK = "ff" * 8
TRIAL_LIMIT = 900
SERVICE_LIMIT = 840
SAME_BOOT = {"h2-baseline", "h3-erased"}
PROVEN = {"a": ("h7-committed-a", "h8-synced-a"), "b": ("h5-committed-b", "h8-first-b", "h8-second-b")}


class Refused(Exception):
    pass


def need(good, text):
    if not good:
        raise Refused(text)


def load(path, size=None):
    with open(path, "rb") as f:
        raw = f.read()
    need(size is None or len(raw) == size, "%s has %d B instead of %s B" % (path, len(raw), size))
    return raw


def store(path, raw):
    with open(path, "xb") as f:
        f.write(raw)


def pair(text):
    need(re.fullmatch("[0-9a-f]{4}", text), "a record is AABB, the bytes of slot A and slot B in hex")
    return bytes.fromhex(text)


def hang(raw):
    word = struct.unpack_from("<I", raw)[0]
    at = (word & 0x3FFFFFF) * 4
    need(word >> 26 == 5 and 64 <= at <= len(raw) - 4, "the first instruction is not a branch")
    need(raw[at:at + 4] != SELF, "this build already hangs")
    return raw[:at] + SELF + raw[at + 4:]


def broken(raw):
    need(bl2.loadable(raw) not in (None, "unstamped"), "not a stamped U-Boot FIT")
    at = raw.find(bl2.STAMP)
    changed = bytearray(raw)
    changed[at - 1] ^= 1
    changed = bytes(changed)
    need(bl2.loadable(changed) is None, "the changed image would still load")
    return changed


def block(raw, record=None, sqnum=0, copy=False, blank=False):
    count, hdr = raw[:64], bytearray(raw[nand.HALF:nand.HALF + 64])
    for head, magic in ((count, b"UBI#"), (hdr, b"UBI!")):
        need(head[:4] == magic and struct.unpack_from(">I", head, 60)[0] == nand.crc(bytes(head[:60])),
             "not a UBI block with a volume")
    at, data_at = struct.unpack_from(">2I", count, 16)
    need((at, data_at) == (nand.HALF, nand.PAGE), "another UBI geometry")
    vid = nand.Vid(bytes(hdr))
    need(vid.volume in (0, 1, bl2.MISC), "the block belongs to volume %d" % vid.volume)
    data = bytearray(raw[nand.PAGE:])
    if record is not None:
        need(vid.volume == bl2.MISC, "only misc has a record")
        if record == "none":
            data[bl2.RECORD:bl2.RECORD + 4] = bytes(4)
        else:
            need(bl2.valid(data), "misc has no record")
            data[0x365:0x367] = pair(record)
    if copy:
        end = len(data.rstrip(b"\xff"))
        end += -end % nand.HALF
        hdr[6] = 1
        struct.pack_into(">4I", hdr, 20, end, 0, 0, nand.crc(bytes(data[:end])))
    struct.pack_into(">Q", hdr, 40, vid.sqnum + sqnum)
    struct.pack_into(">I", hdr, 60, nand.crc(bytes(hdr[:60])))
    if blank:
        need(copy, "a cut change always has the copy flag")
        data = b"\xff" * len(data)
    return raw[:nand.HALF] + bytes(hdr) + raw[nand.HALF + 64:nand.PAGE] + bytes(data)


def region(text):
    if text == "unreadable":
        return None
    need(re.fullmatch("[0-9a-f]{16}", text), "a region is 16 hex digits or unreadable")
    return bytes(bl2.RECORD) + bytes.fromhex(text)


def select(texts):
    choice = bl2.choose(region(texts[0]), [region(text) for text in texts[1:]])
    lines = ["starts %s" % "ab"[choice.slot]]
    lines.append("record from %s" % ("misc or the default" if choice.reserve is None else "reserve_%d" % choice.reserve))
    lines.append("writes %s" % (choice.write[bl2.RECORD:].hex() if choice.write else "nothing"))
    return lines


class Stamp:
    def __init__(self, text):
        raw = bytes.fromhex(text)
        need(len(raw) == 64 and raw[:16] == bl2.STAMP, "a damaged stamp")
        self.sequence = struct.unpack_from("<I", raw, 16)[0]
        self.slot = chr(raw[20])
        self.id = raw[32:].hex()


class Probe:
    def __init__(self, path):
        with open(path) as f:
            lines = f.read().splitlines()
        need(lines and lines[0] == "probe 1" and lines[-1] == "end", "not a complete probe")
        self.facts = {}
        for line in lines[1:-1]:
            key, _, text = line.partition(" ")
            need(key not in self.facts, "%s twice" % key)
            self.facts[key] = text
        for key in ("guard", "misc", "chosen.uboot-build"):
            need(key in self.facts, "%s is missing" % key)
        self.guard = self.facts["guard"]
        self.running = self.facts["chosen.uboot-build"]
        self.stamps = {s: Stamp(self.facts["stamp." + s]) if "stamp." + s in self.facts else None for s in "ab"}
        misc = self.facts["misc"]
        self.record = misc[10:14] if misc.startswith(bl2.MAGIC.hex()) and len(misc) == 16 else None

    def get(self, key):
        need(key in self.facts, "%s is missing" % key)
        return self.facts[key]

    def runs(self, slot):
        stamp = self.stamps[slot]
        need(stamp and self.running == stamp.id, "uboot_%s is not the running loader" % slot)

    def is_guard(self, *wanted):
        need(self.guard in wanted, "the guard says '%s'" % self.guard)

    def is_record(self, *wanted):
        need(self.record in wanted, "misc holds %s" % (self.record or "no record"))

    def copies(self, volume):
        out = []
        for key, text in self.facts.items():
            if key.startswith("vid."):
                vid = nand.Vid(bytes.fromhex(text))
                if vid.volume == volume:
                    out.append(vid.copy)
        return out


def unit(p, name):
    need(re.fullmatch("[0-9a-f]{8}", p.get("boot")), "the mark of the boot is damaged")
    need(p.get("uptime").isdecimal() and p.get("until").isdecimal() and int(p.get("uptime")) <= int(p.get("until")), "the uptime is damaged")
    need(re.fullmatch("[^ ]+ [0-9a-f]{8}", p.get("kernel")), "the kernel is damaged")
    need(name == "h1-unit" or p.get("ubi.ro") == "0", "UBI is read-only")
    need(re.fullmatch("[0-9a-f]{8}", p.get("unit")), "the mark of the unit is damaged")
    need(p.get("sha.tee1") == p.get("sha.tee2"), "tee1 and tee2 differ")
    for index, (part, offset, size) in PARTS.items():
        flags = "0x400" if index == 7 else "0x0"
        need(p.get("mtd.%d" % index) == "%s %d %d %s" % (part, offset, size, flags), "mtd%d is not as expected" % index)
    copies = {p.get("bl2.%d" % i) for i in range(4)}
    need(len(copies) == 1, "the four copies of BL2 differ")
    need(copies.pop().startswith(PREFIX), "an unknown build of BL2")
    for index, (volume, lebs) in enumerate(nand.VOLUMES):
        need(p.get("volume.%d" % index) == "%s dynamic %d" % (volume, lebs), "volume %d is not as expected" % index)
    for image in ("scp", "mcupm"):
        need(p.get("sha.%s_a" % image) == p.get("sha.%s_b" % image), "%s_a and %s_b differ" % (image, image))


def fits(p, name, probes):
    first = probes.get("h1-unit")
    if first:
        for key in ("unit", "bl2.0", "sha.tee1", "sha.scp_a", "sha.mcupm_a"):
            need(p.get(key) == first.get(key), "%s has changed since h1-unit" % key)
    if name != "h1-unit" and "h2-baseline" in probes:
        need(p.get("kernel") == probes["h2-baseline"].get("kernel"), "the kernel has changed since h2-baseline")
    for other, probe in probes.items():
        need(other == name or {other, name} == SAME_BOOT or probe.get("boot") != p.get("boot"),
             "taken in the same boot as %s" % other)


def h1(p, _):
    need(p.record, "misc has no record")
    a, b = (bl2.Entry(x) for x in bytes.fromhex(p.record))
    need(a.priority != b.priority and (a if a.priority > b.priority else b).successful, "misc does not name a successful slot")


def stable(slot, *records):
    def check(p, _):
        p.is_guard("stable " + slot, "stable %s erased" % slot)
        p.is_record(*records)
        p.runs(slot)
    return check


def baseline(p, _):
    p.is_guard("stable a", "stable a erased")
    p.runs("a")
    need(p.stamps["b"] and [p.stamps[s].slot for s in "ab"] == ["a", "b"], "the slots do not hold their own variants")
    need(p.stamps["a"].id != p.stamps["b"].id, "both slots have the same build id")


def erased(p, _):
    p.is_guard("stable a erased")
    need(all(p.get("reserve.%d" % i) == BLANK for i in range(3)), "a reserve is not blank")


def trial(slot):
    armed, used = ("1f8e", "0f8e") if slot == "a" else ("8e1f", "8e0f")

    def check(p, _):
        p.is_guard("trial " + slot)
        need(int(p.get("uptime")) < TRIAL_LIMIT, "the trial is older than its limit")
        p.is_record(armed)
        p.runs(slot)
        held = p.get("reserve.0")
        need(held.startswith(bl2.MAGIC.hex()) and held[10:14] == used, "reserve_0 holds %s" % held)
    return check


def late(first, last):
    def check(p, probes):
        trial("b")(p, probes)
        need(first <= int(p.get("until")) < last, "taken at %s s, not between %d and %d" % (p.get("until"), first, last))
    return check


def fell_back(slot):
    other = "b" if slot == "a" else "a"
    return stable(other, "8f0e" if slot == "b" else "0e8f")


def unconfirmed(guard, before):
    def check(p, probes):
        p.is_guard(guard)
        p.is_record("8f0e")
        p.runs("a")
        need(before in probes, "%s is missing" % before)
        need(p.get("sha.uboot_b") == probes[before].get("sha.uboot_b"), "uboot_b is not the build that ran in %s" % before)
    return check


def different_failures(p, probes):
    fell_back("b")(p, probes)
    need("h6-hang" in probes, "h6-hang is missing")
    need(p.get("sha.uboot_b") != probes["h6-hang"].get("sha.uboot_b"), "uboot_b is still the build that hangs")


def default(p, _):
    need(p.record is None, "misc still has a record")
    p.runs("b")


def both_zero(p, _):
    need(p.record and all(byte & 15 == 0 for byte in bytes.fromhex(p.record)), "the priorities in misc are not zero")
    p.runs("a")


def copied(volume):
    def check(p, _):
        need(1 in p.copies(volume), "no block of the volume has the copy flag")
        p.runs("b")
    return check


def two_blocks(p, _):
    if p.guard == "trial b":
        p.runs("b")
        return "BL2 used the newer block"
    fell_back("b")(p, _)
    return "BL2 used the older block"


def cut(p, _):
    need(re.fullmatch("stable [ab]( erased)?", p.guard), "the guard says '%s'" % p.guard)
    p.runs(p.guard[7])


def second_build(p, probes):
    stable("b", "8e8f")(p, probes)
    need("h8-first-b" in probes, "h8-first-b is missing")
    first = probes["h8-first-b"].stamps["b"]
    need(first and p.stamps["b"].id != first.id, "uboot_b still holds the first build")


def final(p, probes):
    need(p.guard in ("stable a", "stable a erased", "stable b", "stable b erased"), "the guard says '%s'" % p.guard)
    slot = p.guard[7]
    p.runs(slot)
    p.is_record("8f8e" if slot == "a" else "8e8f")
    for slot, names in PROVEN.items():
        sha = p.get("sha.uboot_" + slot)
        proven = [probes[name] for name in names if name in probes]
        need(any(q.stamps[slot] and q.running == q.stamps[slot].id and q.get("sha.uboot_" + slot) == sha for q in proven),
             "uboot_%s is not a build that was committed there" % slot)


CHECKS = (
    ("H1", "h1-unit", h1),
    ("H2", "h2-baseline", baseline),
    ("H3", "h3-erased", erased),
    ("H3", "h5-trial-b", trial("b")),
    ("H4", "h4-copied-misc", copied(6)),
    ("H4", "h4-copied-uboot", copied(1)),
    ("H4", "h4-newer-behind", two_blocks),
    ("H4", "h4-newer-in-front", two_blocks),
    ("H4", "h4-blank-newer", stable("b", "8e8f")),
    ("H5", "h5-trial-b", trial("b")),
    ("H5", "h5-committed-b", stable("b", "8e8f")),
    ("H6", "h6-hang", fell_back("b")),
    ("H6", "h6-unloadable", different_failures),
    ("H6", "h6-late", late(SERVICE_LIMIT - 120, SERVICE_LIMIT)),
    ("H6", "h6-unconfirmed", unconfirmed("stable a", "h6-late")),
    ("H6", "h6-late-kernel", late(SERVICE_LIMIT + 10, TRIAL_LIMIT)),
    ("H6", "h6-unconfirmed-kernel", unconfirmed("stable a erased", "h6-late-kernel")),
    ("H7", "h7-trial-a", trial("a")),
    ("H7", "h7-committed-a", stable("a", "8f8e")),
    ("H7", "h7-failed-a", fell_back("a")),
    ("H7", "h7-default-record", default),
    ("H7", "h7-both-zero", both_zero),
    ("H8", "h8-first-b", stable("b", "8e8f")),
    ("H8", "h8-synced-a", stable("a", "8f8e")),
    ("H8", "h8-second-b", second_build),
    ("H8", "h8-cut-at-arm", cut),
    ("H8", "h8-cut-at-commit", cut),
    ("END", "final", final),
)


def check(folder):
    probes, faults = {}, {}
    for name in dict.fromkeys(name for _, name, _ in CHECKS):
        path = os.path.join(folder, name)
        if os.path.exists(path):
            try:
                probes[name] = Probe(path)
            except (Refused, ValueError) as e:
                faults[name] = str(e)
    results = []
    for item, name, rule in CHECKS:
        note = ""
        if name in faults:
            state, note = "FAIL", faults[name]
        elif name not in probes:
            state = "OPEN"
        else:
            try:
                p = probes[name]
                unit(p, name)
                fits(p, name, probes)
                note = rule(p, probes) or ""
                state = "PASS"
            except (Refused, ValueError, struct.error) as e:
                state, note = "FAIL", str(e)
        results.append((item, name, state, note))
    return results


def main():
    parser = argparse.ArgumentParser(description="Images and checks for the hardware tests of the U-Boot update")
    commands = parser.add_subparsers(dest="command", required=True)
    one = commands.add_parser("select", help="what BL2 does with a record")
    one.add_argument("region", nargs=4, metavar="MISC|RESERVE", help="8 bytes at 0x360 in hex, or unreadable")
    for name, text in (("hang", "make a U-Boot that hangs at its entry"), ("broken", "make a FIT that BL2 cannot load")):
        one = commands.add_parser(name, help=text)
        one.add_argument("source")
        one.add_argument("new")
    one = commands.add_parser("block", help="make a UBI block from the dump of one block of misc or uboot_*")
    one.add_argument("source")
    one.add_argument("new")
    one.add_argument("--record", help="AABB, or none for a misc without a record")
    one.add_argument("--sqnum", type=int, default=0, help="add this to the sequence number")
    one.add_argument("--copy", action="store_true", help="set the copy flag and the data checksum")
    one.add_argument("--blank", action="store_true", help="leave the data blank, as after a power cut")
    commands.add_parser("check", help="judge a folder of probes").add_argument("folder")
    args = parser.parse_args()
    if args.command == "select":
        print("\n".join(select(args.region)))
    elif args.command == "hang":
        store(args.new, hang(load(args.source)))
    elif args.command == "broken":
        store(args.new, broken(load(args.source, 4 * nand.LEB)))
    elif args.command == "block":
        store(args.new, block(load(args.source, nand.PEB), args.record, args.sqnum, args.copy, args.blank))
    else:
        results = check(args.folder)
        for item, name, state, note in results:
            print(" ".join(filter(None, ("%-4s" % state, item, name, note and "(%s)" % note))))
        if any(state != "PASS" for _, _, state, _ in results):
            sys.exit("DO NOT CLOSE THE PORT")
        print("every check passed")


if __name__ == "__main__":
    try:
        main()
    except (Refused, OSError) as e:
        sys.exit("REFUSED: %s" % e)

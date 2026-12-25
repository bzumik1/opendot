#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
import argparse
import hashlib
import json
import os
import re
import struct
import sys
import zlib

PAGE = 4096
OOB = 256
VID_AT = 2048
HEADER = 64
RECORD = 172
RECORDS = 128
TABLE_ID = 0x7FFFEFFF
TABLE_COPIES = 2
UBI_MTD = 7
CHUNK = 1 << 20
VOLUMES = (
    ("uboot_a", 4), ("uboot_b", 4), ("tee1", 3), ("tee2", 3), ("idme_nand", 1),
    ("persist", 20), ("misc", 1), ("boot_a", 53), ("boot_b", 53), ("system_a", 508),
    ("system_b", 508), ("cache", 20), ("userdata", 791), ("mcupm_a", 2), ("mcupm_b", 2),
    ("scp_a", 5), ("scp_b", 5),
)
MOVABLE = ("boot_a", "boot_b", "system_a", "system_b", "cache", "userdata")
PINNED = tuple(name for name, _ in VOLUMES if name not in MOVABLE)
FLASHABLE = ("uboot_a", "uboot_b", "table")
PARTITIONS = (
    ("brhgptlk_0", 0x40000), ("reserve_0", 0xC0000), ("brhgptlk_1", 0x40000), ("reserve_1", 0xC0000),
    ("brhgptlk_2", 0x40000), ("reserve_2", 0xC0000), ("brhgptlk_3", 0x40000), ("ubi0", 0x1FAC0000),
)
BL2_MTDS = (0, 2, 4, 6)
BL2_PREFIX = "376f67abac5b3027"
TWINS = (("tee1", "tee2"), ("scp_a", "scp_b"), ("mcupm_a", "mcupm_b"))
KNOWN = {
    "tee1": "b91f0c7e15fac777beff60ef319a6850f595a6345184bf842389edd75ae664a7",
    "scp_a": "eee02d31595afa378f94a76ea08c160fe434bb2e5616bc5f76599af9146f8502",
    "mcupm_a": "054cee5afda7a34af6de4a822b9cb49d0bade1386aca42b464a0fa63733ecc6f",
}
ROLLBACK = b"anti-rollback-version"
ROLLBACK_WANTED = 2
CHOICE_AT = 0x360
CHOICE_MAGIC = b"\0ABB"
SUM_LINE = re.compile(r"([0-9a-f]{64})  ([A-Za-z0-9_][A-Za-z0-9_.]*)")


class Refused(Exception):
    pass


class Geometry:
    def __init__(self, pages, pebs, volumes):
        self.pages, self.pebs, self.volumes = pages, pebs, volumes
        self.peb = pages * PAGE
        self.leb = self.peb - PAGE
        self.raw_peb = pages * (PAGE + OOB)
        self.ids = {name: index for index, (name, _) in enumerate(volumes)}
        self.names = {index: name for name, index in self.ids.items()}
        self.lebs = dict(volumes)


GEOMETRY = Geometry(64, 2027, VOLUMES)


def ubi_crc(data):
    return zlib.crc32(data) ^ 0xFFFFFFFF


def sha(data):
    return hashlib.sha256(data).digest()


def blank(data):
    return data.count(0xFF) == len(data)


def file_sha(path):
    total = hashlib.sha256()
    with open(path, "rb") as source:
        for part in iter(lambda: source.read(CHUNK), b""):
            total.update(part)
    return total.hexdigest()


def read_sums(folder, name, label):
    try:
        with open(os.path.join(folder, name), "rb") as source:
            text = source.read(CHUNK).decode("ascii")
    except UnicodeDecodeError:
        raise Refused("%s: %s is damaged" % (label, name)) from None
    found = {}
    for line in text.splitlines():
        match = SUM_LINE.fullmatch(line)
        if not match or match.group(2) in found:
            raise Refused("%s: %s is damaged" % (label, name))
        found[match.group(2)] = match.group(1)
    return found


def listing(folder, label):
    if not os.path.isdir(folder):
        raise Refused("%s is not a folder" % label)
    names = os.listdir(folder)
    if any(name.endswith(".part") for name in names):
        raise Refused("%s holds a .part file, it is not finished" % label)
    if "SHA256SUMS" not in names:
        raise Refused("%s has no SHA256SUMS, it is not finished" % label)
    return names


class Dump:
    def __init__(self, folder, label, wanted, allow_unstable=False):
        self.folder, self.label = folder, label
        names = listing(folder, label)
        good = read_sums(folder, "SHA256SUMS", label)
        shaky = read_sums(folder, "UNSTABLE", label) if "UNSTABLE" in names else {}
        if shaky and not allow_unstable:
            raise Refused("%s has unstable files (%s); --allow-unstable reads them anyway" % (label, " ".join(sorted(shaky))))
        self.unstable = sorted(shaky)
        self.partitions, self.ecc = self.manifest()
        for mtd in wanted:
            name = "mtd%d.bin" % mtd
            digest = good.get(name) or shaky.get(name)
            if digest is None or name not in names:
                raise Refused("%s: %s is missing or not in SHA256SUMS" % (label, name))
            self.check_size(mtd, name)
            if file_sha(self.path(mtd)) != digest:
                raise Refused("%s: %s does not match its SHA-256" % (label, name))

    def manifest(self):
        try:
            with open(os.path.join(self.folder, "manifest.json"), "rb") as source:
                state = json.loads(source.read().decode("ascii"))
            if state["version"] != 1:
                raise ValueError("version")
            partitions, ecc = {}, {}
            for entry in state["partitions"]:
                fields = {key: int(entry[key]) for key in ("mtd", "size", "erase", "write", "oob")}
                fields["name"] = str(entry["name"])
                partitions[fields["mtd"]] = fields
            for key, pieces in state["pieces"].items():
                offsets = [offset for piece in pieces for offset in piece["ecc"]]
                if not all(type(offset) is int and offset >= 0 for offset in offsets):
                    raise ValueError("ecc")
                ecc[int(key)] = sorted(set(offsets))
        except (ValueError, KeyError, TypeError, AttributeError):
            raise Refused("%s: manifest.json is damaged" % self.label) from None
        return partitions, ecc

    def check_size(self, mtd, name):
        entry = self.partitions.get(mtd)
        if not entry or entry["write"] != PAGE or entry["oob"] != OOB or entry["size"] <= 0 or entry["size"] % PAGE:
            raise Refused("%s: manifest.json does not describe mtd%d as expected" % (self.label, mtd))
        if mtd == UBI_MTD and (entry["size"] != GEOMETRY.pebs * GEOMETRY.peb or entry["erase"] != GEOMETRY.peb):
            raise Refused("%s: mtd%d has another size than the UBI partition of this Echo" % (self.label, mtd))
        if os.path.getsize(self.path(mtd)) != entry["size"] // PAGE * (PAGE + OOB):
            raise Refused("%s: %s has the wrong size" % (self.label, name))

    def path(self, mtd):
        return os.path.join(self.folder, "mtd%d.bin" % mtd)


class Block:
    def __init__(self, peb, raw):
        data = b"".join(raw[at:at + PAGE] for at in range(0, len(raw), PAGE + OOB))
        spare = b"".join(raw[at + PAGE:at + PAGE + OOB] for at in range(0, len(raw), PAGE + OOB))
        self.peb = peb
        self.blank = blank(data) and blank(spare)
        self.whole, self.spare = sha(data), sha(spare)
        self.body = sha(data[PAGE:])
        self.ec = self.volume = self.claim = self.lnum = self.sqnum = self.table = None
        self.whole_copy = True
        self.problems = []
        if self.blank:
            return
        head = data[:HEADER]
        if head[:5] == b"UBI#\x01" and struct.unpack_from(">I", head, 60)[0] == ubi_crc(head[:60]) \
                and struct.unpack_from(">2I", head, 16) == (VID_AT, PAGE):
            self.ec = struct.unpack_from(">Q", head, 8)[0]
        else:
            self.problems.append("damaged EC header")
        if blank(data[VID_AT:PAGE]):
            if not blank(data[PAGE:]):
                self.problems.append("data without a VID header")
            return
        head = data[VID_AT:VID_AT + HEADER]
        if head[:5] != b"UBI!\x01" or struct.unpack_from(">I", head, 60)[0] != ubi_crc(head[:60]):
            self.claim = struct.unpack_from(">I", head, 8)[0] if head[:4] == b"UBI!" else None
            self.problems.append("damaged VID header")
            return
        self.volume, self.lnum = struct.unpack_from(">2I", head, 8)
        self.claim = self.volume
        self.sqnum = struct.unpack_from(">Q", head, 40)[0]
        if head[6]:
            size, = struct.unpack_from(">I", head, 20)
            crc, = struct.unpack_from(">I", head, 32)
            if size > len(data) - PAGE or ubi_crc(data[PAGE:PAGE + size]) != crc:
                self.whole_copy = False
                self.problems.append("a copy whose data CRC is wrong")
        if self.volume == TABLE_ID:
            self.table = data[PAGE:PAGE + RECORDS * RECORD]


class Flash:
    def __init__(self, dump):
        self.dump, self.label = dump, dump.label
        with open(dump.path(UBI_MTD), "rb") as source:
            self.blocks = [Block(peb, source.read(GEOMETRY.raw_peb)) for peb in range(GEOMETRY.pebs)]
        self.copies = {}
        for block in self.blocks:
            if block.volume is not None:
                self.copies.setdefault((block.volume, block.lnum), []).append(block)

    def copies_of(self, volume, lnum):
        return self.copies.get((volume, lnum), [])

    def leb(self, volume, lnum):
        found = self.copies_of(volume, lnum)
        return max(found, key=lambda block: (block.whole_copy, block.sqnum)) if found else None

    def body(self, volume, lnum):
        block = self.leb(volume, lnum)
        return block.body if block else sha(b"\xff" * GEOMETRY.leb)

    def places(self, volume, lnum):
        return {block.peb for block in self.copies_of(volume, lnum)}

    def table(self, lnum):
        block = self.leb(TABLE_ID, lnum)
        return parse_table(block.table) if block else None

    def uncorrectable(self):
        return {offset // GEOMETRY.peb: offset for offset in reversed(self.dump.ecc.get(UBI_MTD, []))}


def parse_table(data):
    if len(data) < RECORDS * RECORD:
        return None
    found = {}
    for index in range(RECORDS):
        row = data[index * RECORD:(index + 1) * RECORD]
        if struct.unpack_from(">I", row, 168)[0] != ubi_crc(row[:168]):
            return None
        lebs, alignment, data_pad, kind, marker, length = struct.unpack_from(">3I2BH", row)
        if lebs:
            found[index] = (row[16:16 + min(length, 127)], lebs, kind, alignment, data_pad, marker)
    return found


def table_problems(table):
    if table is None:
        return ["a copy is missing or a record has a wrong CRC"]
    problems = []
    for index, (name, lebs) in enumerate(GEOMETRY.volumes):
        row = table.get(index)
        if not row or row[:5] != (name.encode(), lebs, 1, 1, 0):
            problems.append("volume %s has another name, size or type" % name)
        elif row[5]:
            problems.append("volume %s has upd_marker %d" % (name, row[5]))
    if set(table) - set(range(len(GEOMETRY.volumes))):
        problems.append("it has volumes that do not belong there")
    return problems


def baseline(flash):
    for lnum in range(TABLE_COPIES):
        table = flash.table(lnum)
        if table is None or [p for p in table_problems(table) if "upd_marker" not in p]:
            raise Refused("%s: the volume table is not the one of this Echo" % flash.label)
    if flash.leb(TABLE_ID, 0).table != flash.leb(TABLE_ID, 1).table:
        raise Refused("%s: the two copies of the volume table differ" % flash.label)


class Report:
    def __init__(self):
        self.failures = self.notes = 0

    def fail(self, text):
        self.failures += 1
        print("FAIL " + text)

    def note(self, text):
        self.notes += 1
        print("NOTE " + text)

    def judge(self, failed, text):
        (self.fail if failed else self.note)(text)

    def end(self):
        print("%s: %d failures, %d notes" % ("FAIL" if self.failures else "PASS", self.failures, self.notes))
        return 1 if self.failures else 0


def differences(old, new):
    found = []
    for what, have, want in (("contents", old.body, new.body), ("PEB", old.peb, new.peb),
                             ("erase counter", old.ec, new.ec), ("sequence number", old.sqnum, new.sqnum)):
        if have != want:
            found.append("contents" if what == "contents" else "%s %s -> %s" % (what, have, want))
    return found


def sound_once(flash, volume, lnum):
    found = flash.copies_of(volume, lnum)
    if len(found) != 1:
        return "has %d copies, exactly one is expected" % len(found)
    if found[0].problems:
        return "PEB %d: %s" % (found[0].peb, ", ".join(found[0].problems))
    if found[0].peb in flash.uncorrectable():
        return "PEB %d: an uncorrectable page" % found[0].peb
    return None


def compare_strict(report, old, new, volume, lnum, name):
    before, after = old.leb(volume, lnum), new.leb(volume, lnum)
    if not before and not after:
        return
    if not before or not after:
        report.fail("%s LEB %d: %s" % (name, lnum, "was unmapped" if before else "was not mapped before"))
        return
    found = differences(before, after)
    if not found and before.whole != after.whole:
        found = ["bytes outside the LEB data"]
    if found:
        report.fail("%s LEB %d: changed: %s" % (name, lnum, ", ".join(found)))
    elif before.spare != after.spare:
        report.note("%s LEB %d: PEB %d differs in the OOB bytes only" % (name, lnum, after.peb))


def compare_flashed(report, old, new, volume, lnum, name):
    problem = sound_once(new, volume, lnum)
    if problem:
        report.fail("%s LEB %d in NEW %s" % (name, lnum, problem))
        return
    before = old.leb(volume, lnum)
    found = differences(before, new.leb(volume, lnum)) if before else ["was not mapped before"]
    if found:
        report.note("%s LEB %d was written: %s" % (name, lnum, ", ".join(found)))


def compare_table(report, old, new, flashed):
    for lnum in range(TABLE_COPIES):
        if flashed:
            compare_flashed(report, old, new, TABLE_ID, lnum, "volume table")
        else:
            compare_strict(report, old, new, TABLE_ID, lnum, "volume table")
        for problem in table_problems(new.table(lnum)):
            report.fail("volume table copy %d in NEW: %s" % (lnum, problem))
    copies = [new.leb(TABLE_ID, lnum) for lnum in range(TABLE_COPIES)]
    if all(copies) and copies[0].body != copies[1].body:
        report.fail("volume table: the two copies in NEW differ")


def compare_movable(report, old, new, name, same):
    volume = GEOMETRY.ids[name]
    total = GEOMETRY.lebs[name]
    moved = []
    differ = [lnum for lnum in range(total) if old.body(volume, lnum) != new.body(volume, lnum)]
    for lnum in range(total):
        before, after = old.leb(volume, lnum), new.leb(volume, lnum)
        if before and after:
            if (before.peb, before.sqnum) != (after.peb, after.sqnum):
                moved.append((lnum, before.peb, after.peb))
            elif before.whole == after.whole and before.spare != after.spare and same:
                report.note("%s LEB %d: PEB %d differs in the OOB bytes only" % (name, lnum, after.peb))
    if not same:
        print("%s: %d of %d LEBs differ (not judged)" % (name, len(differ), total))
        return
    for lnum in differ:
        report.fail("%s LEB %d: contents differ" % (name, lnum))
    for lnum, before, after in moved:
        if lnum not in differ:
            print("%s LEB %d: moved PEB %d -> %d, same contents" % (name, lnum, before, after))
    print("%s: %d of %d LEBs differ, %d moved or written again" % (name, len(differ), total, len(moved)))


def held_places(flash, keys):
    return {peb for key in keys for peb in flash.places(*key)}


def keys_of(name):
    return [(GEOMETRY.ids[name], lnum) for lnum in range(GEOMETRY.lebs[name])]


def compare_blocks(report, old, new):
    guarded = {GEOMETRY.ids[name] for name in PINNED} | {TABLE_ID}
    touched = {block.peb for flash in (old, new) for block in flash.blocks if block.claim in guarded}
    for flash in (old, new):
        for block in flash.blocks:
            for problem in block.problems:
                report.judge(block.peb in touched, "%s PEB %d: %s" % (flash.label, block.peb, problem))
        for (volume, lnum), found in sorted(flash.copies.items()):
            name = "volume table" if volume == TABLE_ID else GEOMETRY.names.get(volume)
            limit = TABLE_COPIES if volume == TABLE_ID else GEOMETRY.lebs.get(name, 0)
            pebs = " ".join(str(block.peb) for block in found)
            if lnum >= limit:
                report.judge(volume in guarded or any(block.peb in touched for block in found),
                             "%s PEB %s: LEB %d of volume id %d, which does not exist" % (flash.label, pebs, lnum, volume))
            elif len(found) > 1:
                report.judge(volume in guarded, "%s: %d copies of %s LEB %d, PEB %s" % (
                    flash.label, len(found), name, lnum, pebs))
    before = {block.peb for block in old.blocks if block.blank}
    after = {block.peb for block in new.blocks if block.blank}
    for peb in sorted(after - before):
        report.fail("NEW PEB %d: new bad block, or erased and not written again" % peb)
    for peb in sorted(before - after):
        report.note("OLD PEB %d was bad or erased and is in use in NEW" % peb)
    print("bad or blank blocks: %d in OLD, %d in NEW" % (len(before), len(after)))


def compare_uncorrectable(report, old, new, same, flashed):
    strict = [(TABLE_ID, lnum) for lnum in range(TABLE_COPIES)] if "table" not in flashed else []
    for name in PINNED + tuple(same):
        if name not in flashed:
            strict += keys_of(name)
    written = [key for name in flashed if name != "table" for key in keys_of(name)]
    if "table" in flashed:
        written += [(TABLE_ID, lnum) for lnum in range(TABLE_COPIES)]
    compared = held_places(old, strict) | held_places(new, strict) | held_places(new, written)
    for flash in (old, new):
        for mtd, offsets in sorted(flash.dump.ecc.items()):
            for offset in offsets:
                peb = offset // GEOMETRY.peb
                report.judge(mtd != UBI_MTD or peb in compared,
                             "%s mtd%d: uncorrectable page at offset 0x%x" % (flash.label, mtd, offset))


def compare_raw(report, old, new, mtd):
    data_pages, spare_pages = [], []
    step = PAGE + OOB
    with open(old.path(mtd), "rb") as first, open(new.path(mtd), "rb") as second:
        for page in range(old.partitions[mtd]["size"] // PAGE):
            before, after = first.read(step), second.read(step)
            if before[:PAGE] != after[:PAGE]:
                data_pages.append(page)
            elif before != after:
                spare_pages.append(page)
    if data_pages:
        report.fail("mtd%d: %d pages differ, first at offset 0x%x" % (mtd, len(data_pages), data_pages[0] * PAGE))
    if spare_pages:
        report.note("mtd%d: %d pages differ in the OOB bytes only" % (mtd, len(spare_pages)))


def words(text):
    return [word for word in text.split(",") if word] if text else []


def compare(options):
    same, changed, flashed = words(options.same), words(options.changed), words(options.flashed)
    if options.flashed is not None and (not flashed or set(flashed) - set(FLASHABLE)):
        raise Refused("--flashed takes only %s" % ", ".join(FLASHABLE))
    if (set(same) | set(changed)) - set(MOVABLE):
        raise Refused("--same and --changed take only %s" % ", ".join(MOVABLE))
    if set(same) & set(changed):
        raise Refused("a volume is in both --same and --changed")
    missing = [name for name in MOVABLE if name not in same and name not in changed]
    if missing:
        raise Refused("name %s under --same or --changed" % ", ".join(missing))
    same = [name for name in MOVABLE if name in same]
    changed = [name for name in MOVABLE if name in changed]
    old = Dump(options.old, "OLD", range(UBI_MTD + 1), options.allow_unstable)
    new = Dump(options.new, "NEW", range(UBI_MTD + 1), options.allow_unstable)
    for mtd in range(UBI_MTD + 1):
        if old.partitions[mtd] != new.partitions[mtd]:
            raise Refused("the two dumps have different partitions")
    first, second = Flash(old), Flash(new)
    baseline(first)
    report = Report()
    for dump in (old, new):
        for name in dump.unstable:
            report.note("%s %s read differently each time; its uncorrectable pages are named below" % (dump.label, name))
    for mtd in range(UBI_MTD):
        compare_raw(report, old, new, mtd)
    compare_table(report, first, second, "table" in flashed)
    for name in PINNED:
        check = compare_flashed if name in flashed else compare_strict
        for volume, lnum in keys_of(name):
            check(report, first, second, volume, lnum, name)
        empty = [lnum for volume, lnum in keys_of(name) if not first.leb(volume, lnum) and not second.leb(volume, lnum)]
        if empty:
            report.note("%s: %d of %d LEBs are not mapped in either dump, first LEB %d" % (name, len(empty), GEOMETRY.lebs[name], empty[0]))
    for name in MOVABLE:
        compare_movable(report, first, second, name, name in same)
    compare_blocks(report, first, second)
    compare_uncorrectable(report, first, second, same, flashed)
    return report.end()


def ubi_only(folder, allow_unstable):
    dump = Dump(folder, "DUMP", (UBI_MTD,), allow_unstable)
    for name in dump.unstable:
        offsets = " ".join("0x%x" % offset for offset in dump.ecc.get(int(name[3]), [])) if name[3:4].isdigit() else ""
        print("NOTE %s read differently each time, uncorrectable pages at %s" % (name, offsets or "no listed offset"),
              file=sys.stderr)
    flash = Flash(dump)
    baseline(flash)
    return flash


def content(flash, name):
    parts = []
    for volume, lnum in keys_of(name):
        block = flash.leb(volume, lnum)
        if not block:
            parts.append(b"\xff" * GEOMETRY.leb)
            continue
        if not block.whole_copy or block.peb in flash.uncorrectable():
            raise Refused("%s cannot be read soundly from this dump" % name)
        with open(flash.dump.path(UBI_MTD), "rb") as source:
            source.seek(block.peb * GEOMETRY.raw_peb)
            raw = source.read(GEOMETRY.raw_peb)
        parts.append(b"".join(raw[at:at + PAGE] for at in range(PAGE + OOB, len(raw), PAGE + OOB)))
    return b"".join(parts)


def fingerprint(options):
    flash = ubi_only(options.dump, options.allow_unstable)
    for volume, lnum in keys_of("idme_nand"):
        if not flash.leb(volume, lnum):
            print("idme_nand LEB %d is not mapped" % lnum, file=sys.stderr)
    print(hashlib.sha256(content(flash, "idme_nand")).hexdigest())
    return 0


def rollback_versions(data):
    try:
        magic, total, at, strings = struct.unpack_from(">4I", data)
        if magic != 0xD00DFEED or total > len(data):
            return None
        data, found, depth = data[:total], [], 0
        while True:
            token, = struct.unpack_from(">I", data, at)
            at += 4
            if token == 1:
                at = (data.index(b"\0", at) + 4) & ~3
                depth += 1
            elif token == 2:
                depth -= 1
            elif token == 3:
                size, name = struct.unpack_from(">2I", data, at)
                at += 8
                if data[strings + name:data.index(b"\0", strings + name)] == ROLLBACK:
                    if size != 4:
                        return None
                    found.append(struct.unpack_from(">I", data, at)[0])
                at = (at + size + 3) & ~3
            elif token == 9:
                return None if depth else found
            elif token != 4:
                return None
    except (struct.error, ValueError):
        return None


def first_loader(data):
    record = data[CHOICE_AT:CHOICE_AT + 8]
    if record[:4] != CHOICE_MAGIC:
        return None, False
    slots = record[5:7]
    top = 0 if slots[0] & 15 >= slots[1] & 15 else 1
    return "ab"[top], bool(slots[top] & 0x80)


def data_sha(dump, mtd):
    total = hashlib.sha256()
    with open(dump.path(mtd), "rb") as source:
        for raw in iter(lambda: source.read(PAGE + OOB), b""):
            total.update(raw[:PAGE])
    return total.hexdigest()


def identify(options):
    dump = Dump(options.dump, "DUMP", range(UBI_MTD + 1))
    report = Report()
    found = tuple((dump.partitions[mtd]["name"], dump.partitions[mtd]["size"]) for mtd in range(UBI_MTD + 1))
    report.judge(found != PARTITIONS or len(dump.partitions) != len(PARTITIONS), "partitions: %s" % (
        "the eight known ones" if found == PARTITIONS else "not the names and sizes of this Echo"))
    copies = [data_sha(dump, mtd) for mtd in BL2_MTDS]
    report.judge(len(set(copies)) != 1, "BL2: %d different contents in four copies" % len(set(copies)))
    report.judge(not copies[0].startswith(BL2_PREFIX), "BL2: %s, %s build" % (
        copies[0], "the known" if copies[0].startswith(BL2_PREFIX) else "an unknown"))
    flash = Flash(dump)
    baseline(flash)
    problems = table_problems(flash.table(0))
    report.judge(problems, "volume table: %s" % ("; ".join(problems) or "17 volumes, two equal copies, no upd_marker"))
    data = {}
    for name in ("uboot_a", "uboot_b") + tuple(name for pair in TWINS for name in pair):
        data[name] = content(flash, name)
    for first, second in TWINS:
        report.judge(data[first] != data[second], "%s and %s: %s" % (
            first, second, "equal" if data[first] == data[second] else "different"))
        digest = hashlib.sha256(data[first]).hexdigest()
        report.judge(digest != KNOWN[first], "%s: %s, %s version" % (
            first, digest, "the known" if digest == KNOWN[first] else "an unknown"))
    for name in ("uboot_a", "uboot_b", "tee1", "tee2"):
        versions = rollback_versions(data[name])
        report.judge(not versions or set(versions) != {ROLLBACK_WANTED}, "%s: anti-rollback-version %s" % (
            name, "not readable" if not versions else " ".join(str(version) for version in versions)))
    slot, successful = first_loader(content(flash, "misc"))
    report.judge(not successful, "misc: %s" % (
        "no record of BL2" if not slot else "BL2 starts loader %s, %smarked successful" % (slot, "" if successful else "not ")))
    return report.end()


def saved_files(folder):
    names = listing(folder, "FOLDER")
    sums = read_sums(folder, "SHA256SUMS", "FOLDER")
    if not sums:
        raise Refused("FOLDER: SHA256SUMS lists nothing")
    found = []
    for name in sorted(set(names) | set(sums)):
        if not name.endswith(".bin"):
            if name in sums:
                raise Refused("FOLDER: SHA256SUMS lists a file that is not a volume")
            continue
        volume = name[:-4]
        if volume not in GEOMETRY.ids:
            raise Refused("FOLDER holds a .bin file that is not named after a volume")
        if name not in sums or name not in names:
            raise Refused("FOLDER: %s is missing or not in SHA256SUMS" % name)
        path = os.path.join(folder, name)
        if os.path.getsize(path) != GEOMETRY.lebs[volume] * GEOMETRY.leb:
            raise Refused("FOLDER: %s is not the size of the volume" % name)
        if file_sha(path) != sums[name]:
            raise Refused("FOLDER: %s does not match its SHA-256" % name)
        found.append(volume)
    return sorted(found, key=GEOMETRY.ids.get)


def volumes(options):
    names = saved_files(options.folder)
    flash = ubi_only(options.dump, options.allow_unstable)
    bad = 0
    for name in names:
        verdict = "SAME"
        with open(os.path.join(options.folder, name + ".bin"), "rb") as source:
            for volume, lnum in keys_of(name):
                saved = sha(source.read(GEOMETRY.leb))
                block = flash.leb(volume, lnum)
                if block and (not block.whole_copy or block.peb in flash.uncorrectable()):
                    verdict = "UNREADABLE at LEB %d (PEB %d)" % (lnum, block.peb)
                elif flash.body(volume, lnum) != saved:
                    verdict = "DIFFERS first at LEB %d" % lnum
                if verdict != "SAME":
                    break
        bad += verdict != "SAME"
        print("%s: %s" % (name, verdict))
    for name in MOVABLE:
        if name != "userdata" and name not in names:
            print("%s: NOT IN FOLDER" % name)
    print("%s: %d of %d volumes are not SAME" % ("FAIL" if bad else "PASS", bad, len(names)))
    return 1 if bad else 0


class Parser(argparse.ArgumentParser):
    def error(self, message):
        self.print_usage(sys.stderr)
        self.exit(2, "%s: the arguments are not as expected\n" % self.prog)


def parser():
    top = Parser(prog="nand-dump-compare.py", allow_abbrev=False)
    commands = top.add_subparsers(dest="command", required=True, parser_class=Parser)
    one = commands.add_parser("fingerprint", allow_abbrev=False)
    one.add_argument("dump")
    one.set_defaults(run=fingerprint)
    two = commands.add_parser("volumes", allow_abbrev=False)
    two.add_argument("dump")
    two.add_argument("folder")
    two.set_defaults(run=volumes)
    three = commands.add_parser("compare", allow_abbrev=False)
    three.add_argument("old")
    three.add_argument("new")
    three.add_argument("--same")
    three.add_argument("--changed")
    three.add_argument("--flashed")
    three.set_defaults(run=compare)
    four = commands.add_parser("identify", allow_abbrev=False)
    four.add_argument("dump")
    four.set_defaults(run=identify)
    for command in (one, two, three):
        command.add_argument("--allow-unstable", action="store_true")
    return top


def main(arguments=None):
    options = parser().parse_args(arguments)
    try:
        return options.run(options)
    except Refused as reason:
        print("REFUSED %s" % reason, file=sys.stderr)
    except OSError as error:
        name = os.path.basename(str(error.filename)) if isinstance(error.filename, str) else "a file"
        if not re.fullmatch(r"mtd\d\.bin|manifest\.json|SHA256SUMS|UNSTABLE|[a-z0-9_]+\.bin", name):
            name = "a folder or file"
        print("REFUSED cannot read %s: %s" % (name, error.strerror), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())

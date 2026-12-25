#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
import contextlib
import copy
import hashlib
import importlib.util
import io
import json
import os
import struct
import sys
import tempfile
import unittest
import zlib

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location("nand_dump_compare", os.path.join(HERE, "nand-dump-compare.py"))
tool = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(tool)

PAGE, OOB, PAGES, PEBS = 4096, 256, 8, 72
PEB = PAGE * PAGES
LEB = PEB - PAGE
SMALL = (
    ("uboot_a", 4), ("uboot_b", 4), ("tee1", 3), ("tee2", 3), ("idme_nand", 1), ("persist", 2), ("misc", 1),
    ("boot_a", 3), ("boot_b", 3), ("system_a", 4), ("system_b", 4), ("cache", 3), ("userdata", 5),
    ("mcupm_a", 2), ("mcupm_b", 2), ("scp_a", 2), ("scp_b", 2),
)
tool.GEOMETRY = tool.Geometry(PAGES, PEBS, SMALL)
IDS = {name: index for index, (name, _) in enumerate(SMALL)}
TABLE = tool.TABLE_ID
FOLDER = "echo-SERIAL0123456789"


def crc(data):
    return zlib.crc32(data) ^ 0xFFFFFFFF


def table_bytes(rows=None):
    rows = rows or {}
    out = bytearray()
    for index in range(128):
        row = b""
        if index < len(SMALL):
            name, lebs = SMALL[index]
            fields = dict(name=name, lebs=lebs, marker=0, kind=1)
            fields.update(rows.get(index, {}))
            row = struct.pack(">3IBBH", fields["lebs"], 1, 0, fields["kind"], fields["marker"],
                              len(fields["name"])) + fields["name"].encode()
        row = row.ljust(168, b"\0")
        out += row + struct.pack(">I", crc(row))
    return bytes(out).ljust(LEB, b"\0")


class Peb:
    def __init__(self):
        self.ec = 4
        self.vid = None
        self.data = bytearray(b"\xff" * LEB)
        self.spare = bytearray(b"\xff" * (OOB * PAGES))
        self.blank = False
        self.bad_ec = self.bad_vid = False

    def render(self):
        data = bytearray(b"\xff" * PEB)
        spare = self.spare
        if not self.blank:
            head = struct.pack(">4sB3xQIII", b"UBI#", 1, self.ec, 2048, PAGE, 1).ljust(60, b"\0")
            data[:64] = head + struct.pack(">I", crc(head) ^ (1 if self.bad_ec else 0))
            if self.vid:
                v = self.vid
                size = v.get("size", LEB if v["copy"] else 0)
                check = v.get("crc", crc(bytes(self.data[:size])) if v["copy"] else 0)
                head = struct.pack(">4sBBBB2I", b"UBI!", 1, 1, v["copy"], 0, v["volume"], v["lnum"])
                head = head.ljust(20, b"\0") + struct.pack(">4I", size, 0, 0, check)
                head = (head.ljust(40, b"\0") + struct.pack(">Q", v["sqnum"])).ljust(60, b"\0")
                data[2048:2112] = head + struct.pack(">I", crc(head) ^ (1 if self.bad_vid else 0))
            data[PAGE:] = self.data
        return b"".join(bytes(data[i * PAGE:(i + 1) * PAGE]) + bytes(spare[i * OOB:(i + 1) * OOB])
                        for i in range(PAGES))


class Flash:
    def __init__(self):
        self.pebs = [Peb() for _ in range(PEBS)]
        self.low = [bytearray(hashlib.shake_128(b"mtd%d" % mtd).digest(2 * PAGE)) for mtd in range(7)]
        self.low_spare = [bytearray(b"\xff" * (2 * OOB)) for _ in range(7)]
        self.ecc = {}
        self.next = 0
        self.sqnum = 100
        table = table_bytes()
        for lnum in range(2):
            self.add(TABLE, lnum, table)
        for index, (name, lebs) in enumerate(SMALL):
            for lnum in range(lebs):
                self.add(index, lnum, hashlib.shake_128(b"%s %d" % (name.encode(), lnum)).digest(LEB))

    def free(self):
        return next(i for i, p in enumerate(self.pebs) if not p.vid and not p.blank and p.ec == 4)

    def add(self, volume, lnum, data, sqnum=None, copy_flag=0, peb=None, **more):
        peb = self.free() if peb is None else peb
        self.sqnum += 1
        block = self.pebs[peb]
        block.vid = dict(volume=volume, lnum=lnum, sqnum=sqnum or self.sqnum, copy=copy_flag, **more)
        block.data = bytearray(data)
        return peb

    def where(self, name, lnum=0):
        volume = TABLE if name == "table" else IDS[name]
        return next(i for i, p in enumerate(self.pebs) if p.vid and (p.vid["volume"], p.vid["lnum"]) == (volume, lnum))

    def block(self, name, lnum=0):
        return self.pebs[self.where(name, lnum)]

    def erase(self, peb):
        count = self.pebs[peb].ec
        self.pebs[peb] = Peb()
        self.pebs[peb].ec = count + 1

    def move(self, name, lnum=0):
        old = self.where(name, lnum)
        block = self.pebs[old]
        new = self.add(block.vid["volume"], lnum, bytes(block.data), copy_flag=1)
        self.erase(old)
        return old, new

    def write(self, root):
        os.makedirs(root)
        sums, partitions = [], []
        images = [b"".join(bytes(self.low[m][i * PAGE:(i + 1) * PAGE]) + bytes(self.low_spare[m][i * OOB:(i + 1) * OOB])
                           for i in range(2)) for m in range(7)]
        images.append(b"".join(p.render() for p in self.pebs))
        for mtd, image in enumerate(images):
            name = "mtd%d.bin" % mtd
            with open(os.path.join(root, name), "wb") as out:
                out.write(image)
            sums.append("%s  %s\n" % (hashlib.sha256(image).hexdigest(), name))
            partitions.append(dict(mtd=mtd, name="p%d" % mtd, size=len(image) // (PAGE + OOB) * PAGE,
                                   erase=PEB, write=PAGE, oob=OOB))
        pieces = {str(m): [dict(sha256="0" * 64, ecc=self.ecc.get(m, []))] for m in range(8)}
        with open(os.path.join(root, "manifest.json"), "w") as out:
            json.dump(dict(version=1, piece=PEB, partitions=partitions, pieces=pieces), out)
        with open(os.path.join(root, "SHA256SUMS"), "w") as out:
            out.write("".join(sums))
        return root


BASE = Flash()


def state(root):
    found = {}
    for name in sorted(os.listdir(root)):
        with open(os.path.join(root, name), "rb") as source:
            found[name] = hashlib.sha256(source.read()).hexdigest()
    return found


def run(*arguments):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            code = tool.main(list(arguments))
        except SystemExit as stop:
            code = stop.code
    return code, out.getvalue(), err.getvalue()


MOVABLE = ",".join(tool.MOVABLE)


class Case(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = os.path.join(self.temp.name, FOLDER)
        os.mkdir(self.root)
        self.old, self.new = copy.deepcopy(BASE), copy.deepcopy(BASE)
        self.count = 0

    def tearDown(self):
        self.temp.cleanup()

    def folders(self):
        self.count += 1
        old = self.old.write(os.path.join(self.root, "old%d" % self.count))
        new = self.new.write(os.path.join(self.root, "new%d" % self.count))
        return old, new

    def compare(self, *extra, same=MOVABLE, changed=None):
        old, new = self.folders()
        arguments = ["compare", old, new]
        if same is not None:
            arguments += ["--same", same]
        if changed is not None:
            arguments += ["--changed", changed]
        before = state(old), state(new)
        code, out, err = run(*arguments, *extra)
        self.assertEqual(before, (state(old), state(new)), "a dump folder was written")
        self.assertNotIn("SERIAL", out + err)
        return code, out, err

    def passes(self, *extra, **kw):
        code, out, err = self.compare(*extra, **kw)
        self.assertEqual(code, 0, out + err)
        self.assertRegex(out.splitlines()[-1], r"^PASS: 0 failures, \d+ notes$")
        return out

    def fails(self, *texts, extra=(), **kw):
        code, out, err = self.compare(*extra, **kw)
        self.assertEqual(code, 1, out + err)
        self.assertRegex(out.splitlines()[-1], r"^FAIL: [1-9]\d* failures, \d+ notes$")
        for text in texts:
            self.assertRegex(out, "(?m)^FAIL .*" + text)
        return out

    def refused(self, *texts, extra=(), **kw):
        code, out, err = self.compare(*extra, **kw)
        self.assertEqual(code, 2, out + err)
        self.assertNotIn("PASS", out)
        for text in texts:
            self.assertRegex(err, text)
        return err

    def reset(self):
        self.old, self.new = copy.deepcopy(BASE), copy.deepcopy(BASE)


class Compare(Case):
    def test_identical(self):
        out = self.passes()
        self.assertIn("system_a: 0 of 4 LEBs differ, 0 moved or written again", out)
        self.assertNotIn("NOTE", out)

    def test_pinned_block_moved_with_the_same_contents(self):
        for name in tool.PINNED:
            with self.subTest(name):
                self.reset()
                self.new.move(name)
                self.fails("%s LEB 0: changed: PEB" % name)

    def test_pinned_changes(self):
        for name in tool.PINNED:
            for what, change, text in (
                    ("contents", lambda p: p.data.__setitem__(100, p.data[100] ^ 1), "contents"),
                    ("erase counter", lambda p: setattr(p, "ec", p.ec + 1), "erase counter 4 -> 5"),
                    ("sequence number", lambda p: p.vid.__setitem__("sqnum", 5000), "sequence number")):
                with self.subTest(name=name, what=what):
                    self.reset()
                    change(self.new.block(name))
                    self.fails("%s LEB 0: changed: .*%s" % (name, text))

    def test_pinned_unmapped_and_newly_mapped(self):
        self.new.erase(self.new.where("persist", 1))
        self.fails("persist LEB 1: was unmapped")
        self.reset()
        self.old.erase(self.old.where("misc"))
        self.fails("misc LEB 0: was not mapped before")

    def test_pinned_unmapped_in_both_is_a_note(self):
        for side in (self.old, self.new):
            side.erase(side.where("persist", 1))
        out = self.passes()
        self.assertRegex(out, r"NOTE persist: 1 of \d+ LEBs are not mapped in either dump, first LEB 1")

    def test_low_partitions(self):
        for mtd in (0, 6):
            with self.subTest(mtd):
                self.reset()
                self.new.low[mtd][PAGE + 7] ^= 1
                self.fails("mtd%d: 1 pages differ, first at offset 0x1000" % mtd)

    def test_oob_only_is_a_note(self):
        self.new.low_spare[3][5] ^= 1
        self.new.block("tee1").spare[9] ^= 1
        self.new.block("boot_a").spare[9] ^= 1
        self.new.block("table").spare[9] ^= 1
        out = self.passes()
        for text in ("mtd3: 1 pages differ in the OOB", "tee1 LEB 0: PEB", "boot_a LEB 0: PEB", "volume table LEB 0: PEB"):
            self.assertIn("NOTE " + text, out)

    def test_table_moved(self):
        old = self.new.where("table", 1)
        self.new.add(TABLE, 1, self.new.pebs[old].data, sqnum=self.new.pebs[old].vid["sqnum"])
        self.new.erase(old)
        self.fails("volume table LEB 1: changed: PEB")

    def test_table_copies_unequal(self):
        self.new.block("table", 1).data[:] = table_bytes({6: dict(name="misd")})
        self.fails("two copies in NEW differ", "volume misc has another name")

    def test_table_both_changed(self):
        for row, text in ((dict(name="renamed"), "another name"), (dict(lebs=4), "another name, size"),
                          (dict(marker=1), "volume boot_a has upd_marker 1")):
            with self.subTest(row):
                self.reset()
                for lnum in range(2):
                    self.new.block("table", lnum).data[:] = table_bytes({7: row})
                self.fails("volume table copy 0 in NEW: .*%s" % text, "volume table LEB 0: changed: contents")

    def test_table_erase_counter_and_crc(self):
        self.new.block("table").ec += 1
        self.fails("volume table LEB 0: changed: erase counter")
        self.reset()
        self.new.block("table").data[3] ^= 1
        self.fails("copy 0 in NEW: a copy is missing or a record has a wrong CRC")

    def test_old_table_unusable_is_refused(self):
        self.old.block("table", 1).data[3] ^= 1
        self.refused("OLD: the volume table is not the one of this Echo")
        self.reset()
        self.old.block("table", 1).data[:] = table_bytes({6: dict(name="misd")})
        self.refused("OLD: the volume table")

    def test_moved_block_of_a_same_volume_passes_and_is_listed(self):
        old, new = self.new.move("system_a", 2)
        out = self.passes()
        self.assertIn("system_a LEB 2: moved PEB %d -> %d, same contents" % (old, new), out)
        self.assertIn("system_a: 0 of 4 LEBs differ, 1 moved or written again", out)

    def test_same_and_changed(self):
        for name in tool.MOVABLE:
            with self.subTest(name):
                self.reset()
                self.new.block(name, 1).data[LEB - 1] ^= 1
                self.fails("%s LEB 1: contents differ" % name)
                rest = ",".join(n for n in tool.MOVABLE if n != name)
                out = self.passes(same=rest, changed=name)
                self.assertIn("%s: 1 of %d LEBs differ (not judged)" % (name, dict(SMALL)[name]), out)

    def test_volume_lists(self):
        self.refused("name userdata under", same="boot_a,boot_b,system_a,system_b,cache")
        self.refused("name boot_a, boot_b, system_a, system_b, cache, userdata", same=None)
        self.refused("both --same and --changed", changed="cache")
        self.refused("take only", same=MOVABLE + ",misc")
        self.refused("take only", changed="uboot_a")
        self.refused("take only", same=MOVABLE + ",/SERIAL")

    def test_second_copy_with_higher_number_and_wrong_crc(self):
        self.new.add(IDS["boot_b"], 0, b"\x55" * LEB, copy_flag=1, crc=1)
        out = self.passes()
        self.assertIn("NOTE NEW: 2 copies of boot_b LEB 0", out)
        self.assertIn("a copy whose data CRC is wrong", out)
        self.new.add(IDS["misc"], 0, b"\x55" * LEB, copy_flag=1, crc=1)
        self.fails("NEW: 2 copies of misc LEB 0", "a copy whose data CRC is wrong")

    def test_second_copy_with_higher_number_and_right_crc_wins(self):
        self.new.add(IDS["boot_b"], 0, b"\x55" * LEB, copy_flag=1)
        self.fails("boot_b LEB 0: contents differ")

    def test_torn_copy(self):
        self.new.block("cache", 2).vid.update(copy=1, crc=1)
        out = self.passes()
        self.assertIn("a copy whose data CRC is wrong", out)
        self.reset()
        self.new.block("scp_a").vid.update(copy=1, crc=1)
        self.fails("a copy whose data CRC is wrong")

    def test_damaged_headers(self):
        self.new.block("tee2").bad_ec = True
        self.fails("NEW PEB %d: damaged EC header" % self.new.where("tee2"))
        self.reset()
        peb = self.new.where("uboot_b")
        self.new.pebs[peb].bad_vid = True
        self.fails("NEW PEB %d: damaged VID header" % peb, "uboot_b LEB 0: was unmapped")
        self.reset()
        self.new.pebs[PEBS - 1].bad_ec = True
        self.new.pebs[PEBS - 2].data[0] = 0
        out = self.passes()
        self.assertIn("NOTE NEW PEB %d: damaged EC header" % (PEBS - 1), out)
        self.assertIn("NOTE NEW PEB %d: data without a VID header" % (PEBS - 2), out)

    def test_damaged_header_of_a_stale_block_that_claims_a_pinned_volume(self):
        peb = self.new.add(IDS["idme_nand"], 0, b"\x55" * LEB, sqnum=1)
        self.new.pebs[peb].bad_vid = True
        self.fails("NEW PEB %d: damaged VID header" % peb)

    def test_unknown_volume(self):
        self.new.add(99, 0, b"\x55" * LEB)
        out = self.passes()
        self.assertIn("LEB 0 of volume id 99, which does not exist", out)
        self.reset()
        old = self.new.where("persist")
        self.new.pebs[old] = Peb()
        self.new.add(99, 0, b"\x55" * LEB, peb=old)
        self.fails("volume id 99", "persist LEB 0: was unmapped")
        self.reset()
        self.new.add(IDS["tee1"], 7, b"\x55" * LEB)
        self.fails("LEB 7 of volume id 2, which does not exist")

    def test_bad_blocks(self):
        self.new.pebs[PEBS - 1].blank = True
        self.fails("NEW PEB %d: new bad block" % (PEBS - 1))
        self.old.pebs[PEBS - 1].blank = True
        self.passes()
        self.new.pebs[PEBS - 1].blank = False
        out = self.passes()
        self.assertIn("NOTE OLD PEB %d was bad or erased" % (PEBS - 1), out)

    def test_uncorrectable_pages(self):
        for mtd, peb, fails in ((0, None, True), (7, "tee1", True), (7, "table", True), (7, "system_a", True),
                                (7, None, False)):
            with self.subTest(mtd=mtd, peb=peb):
                self.reset()
                offset = 0 if mtd == 0 else (self.new.where(peb) if peb else PEBS - 1) * PEB + PAGE
                self.new.ecc[mtd] = [offset]
                text = "NEW mtd%d: uncorrectable page at offset 0x%x" % (mtd, offset)
                if fails:
                    self.fails(text)
                else:
                    self.assertIn("NOTE " + text, self.passes())
        self.reset()
        offset = self.old.where("system_a") * PEB
        self.old.ecc[7] = [offset]
        self.fails("OLD mtd7: uncorrectable page")
        rest = ",".join(n for n in tool.MOVABLE if n != "system_a")
        self.assertIn("NOTE OLD mtd7: uncorrectable", self.passes(same=rest, changed="system_a"))


class Flashed(Case):
    def rewrite(self, flash, name, data=None):
        lebs = 2 if name == "table" else dict(SMALL)[name]
        for lnum in range(lebs):
            old = flash.where(name, lnum)
            volume = flash.pebs[old].vid["volume"]
            flash.add(volume, lnum, flash.pebs[old].data if data is None else data)
            flash.erase(old)

    def test_each_word(self):
        for name in tool.FLASHABLE:
            with self.subTest(name):
                self.reset()
                self.rewrite(self.new, name, None if name == "table" else b"\x33" * LEB)
                self.fails()
                out = self.passes("--flashed", name)
                self.assertIn("NOTE %s LEB 0 was written" % ("volume table" if name == "table" else name), out)

    def test_all_words(self):
        for name in tool.FLASHABLE:
            self.rewrite(self.new, name)
        self.passes("--flashed", "uboot_a,uboot_b,table")

    def test_refused_words(self):
        for word in ("misc", "uboot_a,misc", "", "boot_a", "tee1", "SERIAL"):
            with self.subTest(word):
                self.refused("--flashed takes only uboot_a, uboot_b, table", extra=("--flashed", word))

    def test_other_pinned_volumes_stay_strict(self):
        self.rewrite(self.new, "uboot_a")
        self.new.move("uboot_b")
        self.fails("uboot_b LEB 0: changed", extra=("--flashed", "uboot_a,table"))

    def test_loader_must_be_complete_and_sound(self):
        for what, change, text in (
                ("missing", lambda f: f.erase(f.where("uboot_a", 3)), "LEB 3 in NEW has 0 copies"),
                ("twice", lambda f: f.add(IDS["uboot_a"], 2, b"\x33" * LEB), "LEB 2 in NEW has 2 copies"),
                ("torn", lambda f: f.block("uboot_a", 1).vid.update(copy=1, crc=1), "LEB 1 in NEW PEB .*data CRC"),
                ("ec", lambda f: setattr(f.block("uboot_a", 1), "bad_ec", True), "LEB 1 in NEW PEB .*damaged EC"),
                ("ecc", lambda f: f.ecc.__setitem__(7, [f.where("uboot_a", 2) * PEB]), "LEB 2 in NEW PEB .*uncorrectable")):
            with self.subTest(what):
                self.reset()
                change(self.new)
                self.fails("uboot_a " + text, extra=("--flashed", "uboot_a"))

    def test_table_copies_unequal(self):
        self.new.block("table", 1).data[:] = table_bytes({6: dict(name="misd")})
        self.fails("two copies in NEW differ", extra=("--flashed", "table"))
        self.reset()
        self.new.block("table", 1).data[-1] ^= 1
        self.fails("two copies in NEW differ", extra=("--flashed", "table"))

    def test_table_volumes_unchanged(self):
        for row in (dict(name="renamed"), dict(lebs=4), dict(marker=1), dict(kind=2)):
            with self.subTest(row):
                self.reset()
                for lnum in range(2):
                    self.new.block("table", lnum).data[:] = table_bytes({7: row})
                self.fails("volume table copy 0 in NEW: .*boot_a", extra=("--flashed", "table"))
        self.reset()
        for lnum in range(2):
            self.new.block("table", lnum).data[:] = table_bytes({17: {}})
        for lnum in range(2):
            raw = bytearray(self.new.block("table", lnum).data)
            row = struct.pack(">3IBBH", 1, 1, 0, 1, 0, 5) + b"extra"
            row = row.ljust(168, b"\0")
            raw[17 * 172:18 * 172] = row + struct.pack(">I", crc(row))
            self.new.block("table", lnum).data[:] = raw
        self.fails("volumes that do not belong there", extra=("--flashed", "table"))

    def test_table_missing_copy(self):
        self.new.erase(self.new.where("table", 0))
        self.fails("volume table LEB 0 in NEW has 0 copies", extra=("--flashed", "table"))


class Unfinished(Case):
    def refusal(self, change, text, *extra):
        old, new = self.folders()
        change(new)
        code, out, err = run("compare", old, new, "--same", MOVABLE, *extra)
        self.assertEqual(code, 2, out + err)
        self.assertRegex(err, text)
        self.assertNotIn("SERIAL", out + err)
        self.assertNotIn("PASS", out)

    def test_refusals(self):
        def remove(name):
            return lambda root: os.unlink(os.path.join(root, name))

        def put(name, text, mode="w"):
            def change(root):
                with open(os.path.join(root, name), mode) as out:
                    out.write(text)
            return change

        def manifest(edit):
            def change(root):
                path = os.path.join(root, "manifest.json")
                with open(path) as source:
                    data = json.load(source)
                edit(data)
                with open(path, "w") as out:
                    json.dump(data, out)
            return change

        for change, text in (
                (remove("SHA256SUMS"), "has no SHA256SUMS"),
                (put("mtd7.bin.part", "x"), r"holds a \.part file"),
                (put("mtd2.bin", b"x", "r+b"), "mtd2.bin does not match"),
                (put("mtd2.bin", b"x", "ab"), "mtd2.bin has the wrong size"),
                (remove("mtd4.bin"), "mtd4.bin is missing"),
                (remove("manifest.json"), "cannot read manifest.json"),
                (put("manifest.json", "{"), "manifest.json is damaged"),
                (put("SHA256SUMS", "junk\n", "a"), "SHA256SUMS is damaged"),
                (manifest(lambda d: d["partitions"][7].update(size=PEB)), "another size than the UBI partition"),
                (manifest(lambda d: d["partitions"][1].update(oob=64)), "does not describe mtd1"),
                (manifest(lambda d: d["partitions"][1].update(name="x")), "different partitions")):
            with self.subTest(text):
                self.refusal(change, text)

    def test_unstable(self):
        def unstable(root):
            path = os.path.join(root, "SHA256SUMS")
            with open(path) as source:
                lines = source.readlines()
            with open(path, "w") as out:
                out.writelines(line for line in lines if "mtd7" not in line)
            with open(os.path.join(root, "UNSTABLE"), "w") as out:
                out.writelines(line for line in lines if "mtd7" in line)
        self.refusal(unstable, "unstable files \\(mtd7.bin\\)")
        self.new.ecc[7] = [(PEBS - 1) * PEB]
        old, new = self.folders()
        unstable(new)
        code, out, err = run("compare", old, new, "--same", MOVABLE, "--allow-unstable")
        self.assertEqual(code, 0, out + err)
        self.assertIn("NOTE NEW mtd7.bin read differently", out)
        self.assertIn("NEW mtd7: uncorrectable page at offset 0x%x" % ((PEBS - 1) * PEB), out)

    def test_arguments_do_not_echo_paths(self):
        code, out, err = run("compare", self.root, self.root, self.root)
        self.assertEqual(code, 2)
        self.assertNotIn("SERIAL", out + err)
        code, out, err = run("fingerprint", os.path.join(self.root, "nothing"))
        self.assertEqual(code, 2)
        self.assertNotIn("SERIAL", out + err)


class Fingerprint(Case):
    def fingerprint(self, *extra):
        dump = self.new.write(os.path.join(self.root, "dump%d" % self.count))
        self.count += 1
        before = state(dump)
        result = run("fingerprint", dump, *extra)
        self.assertEqual(before, state(dump))
        return result

    def test_hash_of_the_whole_volume(self):
        code, out, err = self.fingerprint()
        self.assertEqual((code, out, err), (0, hashlib.sha256(bytes(self.new.block("idme_nand").data)).hexdigest() + "\n", ""))

    def test_unmapped_reads_as_ff(self):
        self.new.erase(self.new.where("idme_nand"))
        code, out, err = self.fingerprint()
        self.assertEqual((code, out), (0, hashlib.sha256(b"\xff" * LEB).hexdigest() + "\n"))
        self.assertIn("not mapped", err)

    def test_refusals(self):
        self.new.ecc[7] = [self.new.where("idme_nand") * PEB + PAGE]
        code, out, err = self.fingerprint()
        self.assertEqual((code, out), (2, ""))
        self.reset()
        self.new.block("table").data[0] ^= 1
        code, out, err = self.fingerprint()
        self.assertEqual((code, out), (2, ""))


class Volumes(Case):
    def saved(self, names=("boot_a", "boot_b", "system_a", "system_b", "cache")):
        folder = os.path.join(self.root, "volumes%d" % self.count)
        os.makedirs(folder)
        sums = []
        for name in names:
            data = b"".join(bytes(self.new.block(name, lnum).data) for lnum in range(dict(SMALL)[name]))
            with open(os.path.join(folder, name + ".bin"), "wb") as out:
                out.write(data)
            sums.append("%s  %s.bin\n" % (hashlib.sha256(data).hexdigest(), name))
        with open(os.path.join(folder, "SHA256SUMS"), "w") as out:
            out.write("".join(sums))
        with open(os.path.join(folder, "save.json"), "w") as out:
            out.write("{}")
        return folder

    def volumes(self, folder):
        dump = self.old.write(os.path.join(self.root, "dump%d" % self.count))
        self.count += 1
        before = state(dump), state(folder)
        code, out, err = run("volumes", dump, folder)
        self.assertEqual(before, (state(dump), state(folder)))
        self.assertNotIn("SERIAL", out + err)
        return code, out, err

    def test_same(self):
        code, out, err = self.volumes(self.saved())
        self.assertEqual(code, 0, out + err)
        self.assertEqual(out.splitlines(), ["boot_a: SAME", "boot_b: SAME", "system_a: SAME", "system_b: SAME",
                                            "cache: SAME", "PASS: 0 of 5 volumes are not SAME"])

    def test_missing_volumes_are_named(self):
        folder = self.saved()
        for name in ("boot_a", "system_b"):
            os.unlink(os.path.join(folder, name + ".bin"))
        path = os.path.join(folder, "SHA256SUMS")
        with open(path) as file:
            lines = [line for line in file if "boot_a" not in line and "system_b" not in line]
        with open(path, "w") as file:
            file.writelines(lines)
        code, out, err = self.volumes(folder)
        self.assertEqual(code, 0, out + err)
        self.assertEqual(out.splitlines(), ["boot_b: SAME", "system_a: SAME", "cache: SAME", "boot_a: NOT IN FOLDER",
                                            "system_b: NOT IN FOLDER", "PASS: 0 of 3 volumes are not SAME"])

    def test_first_differing_leb(self):
        self.new.block("system_a", 2).data[9] ^= 1
        self.new.block("system_a", 3).data[9] ^= 1
        code, out, err = self.volumes(self.saved())
        self.assertEqual(code, 1, out + err)
        self.assertIn("system_a: DIFFERS first at LEB 2", out)
        self.assertEqual(out.splitlines()[-1], "FAIL: 1 of 5 volumes are not SAME")

    def test_uncorrectable(self):
        self.old.ecc[7] = [self.old.where("cache", 1) * PEB + PAGE]
        code, out, err = self.volumes(self.saved())
        self.assertEqual(code, 1, out + err)
        self.assertIn("cache: UNREADABLE at LEB 1", out)

    def test_refusals(self):
        def put(name, data=b"x", mode="wb"):
            def change(folder):
                with open(os.path.join(folder, name), mode) as out:
                    out.write(data)
            return change

        for change, text in (
                (lambda f: os.unlink(os.path.join(f, "SHA256SUMS")), "has no SHA256SUMS"),
                (put("system_a.bin.part"), r"\.part file"),
                (put("boot_a.bin", b"x", "r+b"), "boot_a.bin does not match"),
                (put("boot_a.bin", b"x", "ab"), "boot_a.bin is not the size"),
                (lambda f: os.unlink(os.path.join(f, "boot_a.bin")), "boot_a.bin is missing"),
                (put("misc.bin"), "misc.bin is missing or not in"),
                (put("SERIAL.bin"), "not named after a volume"),
                (put("SHA256SUMS", b""), "lists nothing"),
                (put("SHA256SUMS", b"%s  save.json\n" % (b"0" * 64), "ab"), "not a volume")):
            with self.subTest(text):
                folder = self.saved()
                change(folder)
                code, out, err = self.volumes(folder)
                self.assertEqual((code, out), (2, ""), err)
                self.assertRegex(err, text)


def fit(*versions, extra=b""):
    strings = b"description\0anti-rollback-version\0"
    body = struct.pack(">I4x", 1)
    for index, version in enumerate(versions):
        body += struct.pack(">I", 1) + (b"conf-%d\0" % index).ljust(8, b"\0")
        body += struct.pack(">3I", 3, 5, 0) + b"text\0\0\0\0" + struct.pack(">I", 4)
        body += struct.pack(">3I", 3, len(version), 12) + version + struct.pack(">I", 2)
    body += extra + struct.pack(">2I", 2, 9)
    size = 40 + len(body) + len(strings)
    return struct.pack(">10I", 0xD00DFEED, size, 40, 40 + len(body), 40, 17, 16, 0, len(strings), len(body)) + body + strings


TWO = struct.pack(">I", 2)


class Identify(Case):
    def setUp(self):
        super().setUp()
        for name in ("uboot_a", "uboot_b", "tee1", "tee2"):
            self.fill(name, fit(TWO))
        self.choose(0x8F, 0x8E)
        for name in ("scp", "mcupm"):
            self.new.block(name + "_b", 0).data[:] = self.new.block(name + "_a", 0).data
            self.new.block(name + "_b", 1).data[:] = self.new.block(name + "_a", 1).data
        for mtd in tool.BL2_MTDS:
            self.new.low[mtd][:] = self.new.low[0]
        self.saved = {key: getattr(tool, key) for key in ("PARTITIONS", "BL2_PREFIX", "KNOWN")}
        tool.PARTITIONS = tuple(("p%d" % mtd, (2 * PAGE if mtd < 7 else PEBS * PEB)) for mtd in range(8))
        tool.BL2_PREFIX = hashlib.sha256(self.new.low[0]).hexdigest()[:16]
        tool.KNOWN = {name: self.volume(name) for name in ("tee1", "scp_a", "mcupm_a")}

    def tearDown(self):
        for key, value in self.saved.items():
            setattr(tool, key, value)
        super().tearDown()

    def fill(self, name, data):
        self.new.block(name).data[:] = data.ljust(LEB, b"\0")

    def choose(self, first, second, magic=b"\0ABB"):
        self.fill("misc", bytes(0x360) + magic + bytes((0, first, second, 0)))

    def volume(self, name):
        return hashlib.sha256(b"".join(bytes(self.new.block(name, n).data) for n in range(dict(SMALL)[name]))).hexdigest()

    def identify(self):
        dump = self.folders()[1]
        before = state(dump)
        code, out, err = run("identify", dump)
        self.assertEqual(before, state(dump), "the dump folder was written")
        self.assertNotIn("SERIAL", out + err)
        return code, out, err

    def stops(self, text):
        code, out, err = self.identify()
        self.assertEqual(code, 1, out + err)
        self.assertRegex(out, "(?m)^FAIL " + text)
        self.assertRegex(out.splitlines()[-1], r"^FAIL: [1-9]")

    def test_known_unit(self):
        for change in (lambda: None, lambda: self.fill("uboot_b", fit(TWO, TWO))):
            change()
            for name, lnum in (("tee2", 1), ("tee2", 2)):
                self.new.block(name, lnum).data[:] = self.new.block("tee1", lnum).data
            code, out, err = self.identify()
            self.assertEqual(code, 0, out + err)
            self.assertNotIn("FAIL", out)
            self.assertIn("NOTE BL2: %s, the known build" % hashlib.sha256(self.new.low[0]).hexdigest(), out)
            self.assertNotIn(self.volume("idme_nand"), out)

    def test_rollback_version(self):
        for data, text in (
                (fit(struct.pack(">I", 3)), "3"), (fit(struct.pack(">I", 1)), "1"), (fit(TWO, struct.pack(">I", 3)), "2 3"),
                (fit(), "not readable"), (fit(b"\0" * 3 + b"\2" + bytes(4)), "not readable"), (b"", "not readable"),
                (fit(TWO)[:90], "not readable"), (fit(TWO, extra=struct.pack(">I", 7)), "not readable"),
                (fit(TWO, extra=struct.pack(">I", 1) + b"x\0\0\0"), "not readable")):
            for name in ("uboot_a", "uboot_b", "tee1", "tee2"):
                with self.subTest(name=name, text=text):
                    held = bytes(self.new.block(name).data)
                    self.fill(name, data)
                    self.stops("%s: anti-rollback-version %s$" % (name, text))
                    self.new.block(name).data[:] = held

    def test_first_loader(self):
        for lnum in (1, 2):
            self.new.block("tee2", lnum).data[:] = self.new.block("tee1", lnum).data
        for first, second, slot in ((0x8F, 0x3E, "a"), (0x3E, 0x8F, "b"), (0x8F, 0x0F, "a"), (0x80, 0x70, "a")):
            with self.subTest(first=first, second=second):
                self.choose(first, second)
                code, out, err = self.identify()
                self.assertEqual(code, 0, out + err)
                self.assertIn("NOTE misc: BL2 starts loader %s, marked successful\n" % slot, out)
        for first, second, slot in ((0x3F, 0x8E, "a"), (0x8E, 0x3F, "b"), (0x7F, 0x8F, "a"), (0x3F, 0x3E, "a")):
            with self.subTest(first=first, second=second):
                self.choose(first, second)
                self.stops("misc: BL2 starts loader %s, not marked successful$" % slot)
        self.choose(0x8F, 0x8E, b"\0ABC")
        self.stops("misc: no record of BL2$")
        self.new.erase(self.new.where("misc"))
        self.stops("misc: no record of BL2$")

    def test_bl2(self):
        self.new.low[4][9] ^= 1
        self.stops("BL2: 2 different contents")
        for mtd in tool.BL2_MTDS:
            self.new.low[mtd][:] = self.new.low[4]
        self.stops("BL2: [0-9a-f]{64}, an unknown build")

    def test_firmware(self):
        for name, twin in tool.TWINS:
            with self.subTest(name):
                self.new.block(twin, 1).data[5] ^= 1
                self.stops("%s and %s: different" % (name, twin))
                self.new.block(name, 1).data[5] ^= 1
                self.stops("%s: [0-9a-f]{64}, an unknown version" % name)

    def test_layout(self):
        tool.PARTITIONS = tool.PARTITIONS[:7] + (("ubi1", tool.PARTITIONS[7][1]),)
        self.stops("partitions: not the names and sizes")
        tool.PARTITIONS = self.saved["PARTITIONS"]
        for lnum in range(2):
            self.new.block("table", lnum).data[:] = table_bytes({7: dict(marker=1)})
        self.stops("volume table: volume boot_a has upd_marker 1")

    def test_refusals(self):
        self.new.block("table", 1).data[3] ^= 1
        code, out, err = self.identify()
        self.assertEqual((code, "PASS" in out), (2, False), out + err)
        self.new = copy.deepcopy(BASE)
        self.new.erase(self.new.where("uboot_a"))
        self.stops("uboot_a: anti-rollback-version not readable")


if __name__ == "__main__":
    unittest.main()

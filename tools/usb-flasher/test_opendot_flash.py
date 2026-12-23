#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE / "lab"))
from check_fit import APPLETS
from make_fixtures import LEB, container, containers, half, pairs, packed, stamped

BARE = "awk cat chmod dd dirname find grep mkdir mount mv rm sha256sum sleep sort tr umount".split()
SCRIPT = (HERE / "opendot-flash.sh").read_text()
REASONS = {
    "uboot-v1": "declares anti-rollback-version 1",
    "uboot-v3": "declares anti-rollback-version 3",
    "uboot-v258": "declares anti-rollback-version 258",
    "uboot-no-version": "has no anti-rollback-version in /configurations/conf-1",
    "uboot-version-in-image": "has no anti-rollback-version in /configurations/conf-1",
    "uboot-second-v3": "declares anti-rollback-version 3 in /configurations/conf-2",
    "uboot-second-none": "has no anti-rollback-version in /configurations/conf-2",
    "uboot-image-v3": "declares anti-rollback-version 3 in /images/kernel-1",
    "uboot-other-name": "has no /configurations/conf-1",
    "uboot-long-version": "has an anti-rollback-version of 8 bytes",
    "uboot-twice": "declares anti-rollback-version 3 in /configurations/conf-1",
    "uboot-late": "damaged FIT property",
    "uboot-behind": "has data behind its FIT",
    "uboot-cut": "is cut, its FIT has",
    "uboot-structure": "damaged FIT structure",
    "uboot-hash": "is damaged, /images/kernel-1/hash-1 is wrong",
    "uboot-noise": "REFUSED",
    "stamp-v3": "declares anti-rollback-version 3",
    "stamp-letter": "without a slot",
    "stamp-zero": "without a sequence",
    "stamp-label": "damaged label",
    "stamp-no-label": "damaged label",
    "stamp-id": "whose id does not belong to this loader",
    "stamp-twice": "more than one slot stamp",
    "stamp-hash": "is damaged, /images/kernel-1/hash-1 is wrong",
    "stamp-broken": "is damaged, /images/kernel-1/hash-1 is wrong",
    "stamp-no-hash": "has no hash of its loader",
    "stamp-outside": "has a slot stamp outside its loader",
    "stamp-second": "foreign node /configurations/conf-2",
    "stamp-fdt": "foreign property /configurations/conf-1:fdt",
    "stamp-image": "not an ARM64 image",
    "stamp-offset": "foreign property /images/kernel-1:data-offset",
    "stamp-position": "foreign property /images/kernel-1:data-position",
    "stamp-size": "foreign property /images/kernel-1:data-size",
    "stamp-elsewhere": "foreign property /images/kernel-1:anti-rollback-version",
    "stamp-md5": "a hash that is not sha256, sha1 or crc32",
    "stamp-nested": "foreign node /images/kernel-1/hash-0/inner",
    "stamp-same-node": "has a slot stamp and /images/kernel-1/hash-1 twice",
    "stamp-same-property": "has a slot stamp and /images/kernel-1:description twice",
    "stamp-no-branch": "does not begin with a branch into itself",
    "stamp-near-branch": "does not begin with a branch into itself",
    "stamp-far-branch": "does not begin with a branch into itself",
    "stamp-back-branch": "does not begin with a branch into itself",
}


class LoaderTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.work = Path(tempfile.mkdtemp())
        cls.addClassCleanup(shutil.rmtree, cls.work)
        busybox = shutil.which("busybox")
        applets = subprocess.run([busybox, "--list"], check=True, capture_output=True, text=True).stdout.split()
        cls.bin = cls.work / "bin"
        cls.bin.mkdir()
        for name in ("busybox", *BARE):
            (cls.bin / name).symlink_to(busybox)
        cls.absent = set(APPLETS) - set(applets)
        head, tail = SCRIPT.split("\ncommand=${1:-}\n")
        cls.library = cls.work / "library.sh"
        cls.library.write_text(head.replace("\nRUN=/run/opendot-flash\n", f"\nRUN={cls.work}/run\n"))
        for name, data in {"plain": packed(container("plain")), "bare": packed(container("bare", hashes=())),
                           **containers(), **stamped(), **pairs()}.items():
            (cls.work / name).write_bytes(data)

    def run_shell(self, *arguments):
        return subprocess.run([self.bin / "busybox", "ash", "-c", '. "$0"; "$@"', self.library, *map(str, arguments)],
                              check=False, cwd=self.work, env={"PATH": str(self.bin)}, capture_output=True, text=True)

    def refused(self, reason, *arguments):
        result = self.run_shell(*arguments)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(reason, result.stderr)
        self.assertNotIn("not found", result.stderr)

    def test_the_host_busybox_has_every_applet(self):
        self.assertEqual(self.absent, set())

    def test_accepts_good_loaders(self):
        for name, slot, text in (("plain", "a", "no slot stamp"), ("plain", "b", "no slot stamp"),
                                 ("bare", "a", "it has no hash of its loader"), ("pair-a", "a", "slot a, sequence 5 label 0.5.0, id"),
                                 ("older-b", "b", "slot b, sequence 4 label 0123456789a, id")):
            with self.subTest(name, slot=slot):
                result = self.run_shell("check_loader", name, 4 * LEB, slot)
                self.assertEqual((result.returncode, result.stderr), (0, ""))
                self.assertIn(text, result.stdout)

    def test_refuses_bad_loaders(self):
        self.assertEqual(set(REASONS), {*containers(), *stamped()})
        for name, reason in REASONS.items():
            with self.subTest(name):
                self.refused(reason, "check_loader", name, 4 * LEB, "a")

    def test_refuses_the_wrong_slot(self):
        self.refused("is stamped for slot a, not for slot b", "check_loader", "pair-a", 4 * LEB, "b")
        self.refused("is stamped for slot b, not for slot a", "check_loader", "pair-b", 4 * LEB, "a")

    def test_pairs(self):
        for name in ("pair", "older"):
            result = self.run_shell("same_build", f"{name}-a", "a", f"{name}-b", "b")
            self.assertEqual((result.returncode, result.stderr), (0, ""))
            self.assertIn("one build for both slots", result.stdout)
        for first, second, reason in (("pair-a", "other-b", "differ in more than the slot"),
                                      ("pair-a", "later-b", "are different builds"), ("pair-a", "label-b", "are different builds"),
                                      ("pair-b", "pair-a", "is stamped for slot b, not for slot a"),
                                      ("pair-a", "plain", "plain has no slot stamp"), ("plain", "pair-b", "plain has no slot stamp")):
            with self.subTest(first, second=second):
                self.refused(reason, "same_build", first, "a", second, "b")

    def test_a_flipped_bit_anywhere_in_a_half_is_refused(self):
        data = half("pair", b"b")
        for number, offset in enumerate((60, 700, 100000, len(data.rstrip(b"\0")) - 20)):
            changed = bytearray(data)
            changed[offset] ^= 1
            path = self.work / f"flipped-{number}"
            path.write_bytes(changed)
            with self.subTest(offset):
                self.refused("", "same_build", "pair-a", "a", path, "b")


if __name__ == "__main__":
    unittest.main()

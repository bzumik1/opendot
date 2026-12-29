#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / "lab"))
from make_fixtures import container, containers, packed, pairs, stamped

REASONS = {
    "uboot-v1": "has the bytes 0 0 0 1",
    "uboot-v3": "has the bytes 0 0 0 3",
    "uboot-v258": "has the bytes 0 0 1 2",
    "uboot-no-version": "no anti-rollback-version in /configurations/conf-1",
    "uboot-version-in-image": "no anti-rollback-version in /configurations/conf-1",
    "uboot-second-v3": "in /configurations/conf-2 has the bytes 0 0 0 3",
    "uboot-second-none": "no anti-rollback-version in /configurations/conf-2",
    "uboot-image-v3": "in /images/kernel-1 has the bytes 0 0 0 3",
    "uboot-other-name": "no configuration conf-1",
    "uboot-long-version": "has the bytes 0 0 0 0 0 0 0 2",
    "uboot-twice": "/configurations/conf-1 has anti-rollback-version more than once",
    "uboot-late": "no anti-rollback-version in /configurations/conf-1",
    "uboot-behind": "data behind the FIT",
    "uboot-cut": "cut, its FIT has",
    "uboot-structure": "damaged FIT structure",
    "uboot-hash": "damaged, /images/kernel-1/hash-1 is wrong",
    "uboot-noise": "cut, its FIT has",
}
STAMPS = {
    "stamp-v3": "has the bytes 0 0 0 3",
    "stamp-letter": "without a slot",
    "stamp-zero": "without a sequence",
    "stamp-label": "damaged label",
    "stamp-no-label": "damaged label",
    "stamp-id": "wrong id",
    "stamp-twice": "more than one slot stamp",
    "stamp-hash": "damaged, /images/kernel-1/hash-1 is wrong",
    "stamp-broken": "damaged, /images/kernel-1/hash-1 is wrong",
    "stamp-no-hash": "no hash of the loader",
    "stamp-outside": "slot stamp",
    "stamp-second": "foreign node /configurations/conf-2",
    "stamp-fdt": "foreign properties in /configurations/conf-1",
    "stamp-image": "without its ARM64 header",
    "stamp-offset": "foreign properties in /images/kernel-1",
    "stamp-position": "foreign properties in /images/kernel-1",
    "stamp-size": "foreign properties in /images/kernel-1",
    "stamp-elsewhere": "foreign properties in /images/kernel-1",
    "stamp-md5": "another kind of hash in /images/kernel-1/hash-2",
    "stamp-nested": "foreign node /images/kernel-1/hash-0/inner",
    "stamp-same-node": "/images/kernel-1/hash-1 is there twice",
    "stamp-same-property": "/images/kernel-1 has a property twice",
    "stamp-no-branch": "without its entry branch",
    "stamp-near-branch": "without its entry branch",
    "stamp-far-branch": "without its entry branch",
    "stamp-back-branch": "without its entry branch",
}


class CheckUbootTest(unittest.TestCase):
    def check(self, *images):
        with tempfile.TemporaryDirectory() as directory:
            paths = [Path(directory) / f"container-{number}" for number in range(len(images))]
            for path, data in zip(paths, images):
                path.write_bytes(data)
            option = ["--pair"] if len(images) == 2 else []
            return subprocess.run([HERE / "check_uboot.py", *option, *paths], check=False, capture_output=True, text=True)

    def test_accepts_version_two_everywhere(self):
        for data in (packed(container("good")), packed(container("two", (("conf-1", 2), ("conf-2", 2)))),
                     packed(container("image", image=[("anti-rollback-version", bytes((0, 0, 0, 2)))]))):
            result = self.check(data)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(result.stdout.startswith(hashlib.sha256(data).hexdigest()))

    def test_refuses_every_bad_container(self):
        for fixtures, reasons in ((containers(), REASONS), (stamped(), STAMPS)):
            self.assertEqual(set(fixtures), set(reasons))
            for name, data in fixtures.items():
                with self.subTest(name):
                    result = self.check(data)
                    self.assertEqual(result.returncode, 1)
                    self.assertIn("REFUSED", result.stderr)
                    self.assertIn(reasons[name], result.stderr)

    def test_refuses_a_node_that_hides_another(self):
        data = packed(container("shadow", (("conf-1@1", 2), ("conf-1", 3))))
        self.assertIn("has a unit address", self.check(data).stderr)

    def test_refuses_more_nodes_than_a_container_has(self):
        data = packed(container("crowd", extra=[(f"signature-{number}", []) for number in range(30)]))
        self.assertIn("more than 32 nodes", self.check(data).stderr)

    def test_accepts_a_stamped_pair(self):
        halves = pairs()
        for name in ("pair", "older"):
            result = self.check(halves[f"{name}-a"], halves[f"{name}-b"])
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("for both slots", result.stdout)

    def test_refuses_a_new_pair_with_another_os_and_still_reads_each_half(self):
        halves = pairs()
        old = [halves["installed-a"], halves["installed-b"]]
        for data in old:
            result = self.check(data)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("build 0.5.0, sequence 5", result.stdout)
        for images in (old, [old[0], halves["pair-b"]], [halves["pair-a"], old[1]]):
            result = self.check(*images)
            self.assertEqual(result.returncode, 1)
            self.assertIn("names another os than linux", result.stderr)

    def test_refuses_two_loaders_that_are_no_pair(self):
        halves = pairs()
        same = halves["pair-a"]
        for other, reason in ((same, "stamped for slot a, not for slot b"), (halves["other-b"], "differ in more than"),
                              (halves["later-b"], "two different builds"), (halves["label-b"], "two different builds"),
                              (packed(container("plain")), "no slot stamp for slot b")):
            result = self.check(same, other)
            self.assertEqual(result.returncode, 1)
            self.assertIn(reason, result.stderr)
        self.assertIn("stamped for slot b, not for slot a", self.check(halves["pair-b"], same).stderr)

    def test_refuses_an_unpacked_container(self):
        self.assertIn("bytes instead of", self.check(container("bare")).stderr)


if __name__ == "__main__":
    unittest.main()

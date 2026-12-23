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
from make_fixtures import container, containers, packed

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
    "uboot-noise": "cut, its FIT has",
}


class CheckUbootTest(unittest.TestCase):
    def check(self, data):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "container"
            path.write_bytes(data)
            return subprocess.run([HERE / "check_uboot.py", path], check=False, capture_output=True, text=True)

    def test_accepts_version_two_everywhere(self):
        for data in (packed(container("good")), packed(container("two", (("conf-1", 2), ("conf-2", 2)))),
                     packed(container("image", image=[("anti-rollback-version", bytes((0, 0, 0, 2)))]))):
            result = self.check(data)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(result.stdout.startswith(hashlib.sha256(data).hexdigest()))

    def test_refuses_every_bad_container(self):
        fixtures = containers()
        self.assertEqual(set(fixtures), set(REASONS))
        for name, data in fixtures.items():
            with self.subTest(name):
                result = self.check(data)
                self.assertEqual(result.returncode, 1)
                self.assertIn("REFUSED", result.stderr)
                self.assertIn(REASONS[name], result.stderr)

    def test_refuses_an_unpacked_container(self):
        self.assertIn("bytes instead of", self.check(container("bare")).stderr)


if __name__ == "__main__":
    unittest.main()

# SPDX-License-Identifier: MIT OR Apache-2.0
import tempfile
import unittest
from importlib import metadata
from pathlib import Path
from unittest import mock

from wwt import common


class Packages(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.text = "one==1.2 \\\n    --hash=sha256:00\ntwo-b==3.0.post1\n"
        (self.folder / "x.txt").write_text(self.text)

    def installed(self, **versions):
        def version(name):
            if name not in versions:
                raise metadata.PackageNotFoundError(name)
            return versions[name]

        with mock.patch.object(metadata, "version", version):
            return common.pinned_packages("x.txt", self.folder)

    def test_the_pinned_packages(self):
        digest = self.installed(**{"one": "1.2", "two-b": "3.0.post1"})
        self.assertEqual(digest, common.sha256(self.text.encode()))

    def test_other_packages(self):
        with self.assertRaisesRegex(common.Refused, "one 1.2, but 1.3 is installed"):
            self.installed(**{"one": "1.3", "two-b": "3.0.post1"})
        with self.assertRaisesRegex(common.Refused, "but no version is installed"):
            self.installed(one="1.2")

    def test_a_file_without_pins(self):
        (self.folder / "x.txt").write_text("one>=1\n")
        with self.assertRaisesRegex(common.Refused, "pins no package"):
            self.installed()

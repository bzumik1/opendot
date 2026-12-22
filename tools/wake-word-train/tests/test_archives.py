# SPDX-License-Identifier: MIT OR Apache-2.0
import io
import random
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

from wwt import archives
from wwt.common import Refused


class Archives(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def zipped(self, entries, method=zipfile.ZIP_DEFLATED):
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w", method) as archive:
            for name, content in entries:
                archive.writestr(name, content)
        return data.getvalue()

    def written(self, name, data):
        path = self.folder / name
        path.write_bytes(data)
        return path

    def test_a_tar(self):
        path = self.folder / "x.tar.gz"
        with tarfile.open(path, "w:gz") as archive:
            for name in ("a.wav", "b.txt", "../c.wav"):
                member = tarfile.TarInfo(name)
                member.size = 3
                archive.addfile(member, io.BytesIO(b"abc"))
            link = tarfile.TarInfo("d.wav")
            link.type = tarfile.SYMTYPE
            link.linkname = "/etc/passwd"
            archive.addfile(link)
        found = dict(archives.tar_members(path, lambda name: name.endswith(".wav")))
        self.assertEqual(found, {"a.wav": b"abc", "../c.wav": b"abc"})
        self.assertEqual([item.name for item in self.folder.iterdir()], ["x.tar.gz"])

    def test_a_zip(self):
        entries = [("a/", b""), ("a/one.wav", b"1" * 999), ("two", b"")]
        for method in (zipfile.ZIP_DEFLATED, zipfile.ZIP_STORED):
            path = self.written("x.zip", self.zipped(entries, method))
            with archives.Zip([path]) as archive:
                self.assertEqual(sorted(archive.members), ["a/one.wav", "two"])
                self.assertEqual(archive.read("a/one.wav"), b"1" * 999)
                self.assertEqual(archive.read("two"), b"")
                with self.assertRaisesRegex(Refused, "is not in"):
                    archive.read("three")

    def test_a_zip_in_parts(self):
        content = random.Random(1).randbytes(5000)
        data = bytearray(self.zipped([("one", content)], zipfile.ZIP_STORED))
        cut = 2000
        end = data.rfind(archives.END)
        data[end + 4 : end + 6] = (1).to_bytes(2, "little")
        start = int.from_bytes(data[end + 16 : end + 20], "little")
        data[end + 6 : end + 8] = (1).to_bytes(2, "little")
        data[end + 16 : end + 20] = (start - cut).to_bytes(4, "little")
        first = self.written("x.z01", bytes(data[:cut]))
        last = self.written("x.zip", bytes(data[cut:]))
        with archives.Zip([first, last]) as archive:
            self.assertEqual(archive.read("one"), content)
        with self.assertRaisesRegex(Refused, "does not have 1 parts"):
            archives.Zip([last])

    def test_a_zip_with_a_wrong_checksum(self):
        data = bytearray(self.zipped([("one", b"abcdef")], zipfile.ZIP_STORED))
        data[data.find(b"abcdef")] ^= 1
        with (
            archives.Zip([self.written("x.zip", bytes(data))]) as archive,
            self.assertRaisesRegex(Refused, "is damaged"),
        ):
            archive.read("one")

    def test_a_zip_that_grows(self):
        data = bytearray(self.zipped([("one", b"0" * 100000)]))
        at = data.find(archives.CENTRAL)
        data[at + 24 : at + 28] = (10).to_bytes(4, "little")
        with (
            archives.Zip([self.written("x.zip", bytes(data))]) as archive,
            self.assertRaisesRegex(Refused, "is damaged"),
        ):
            archive.read("one")

    def test_damaged_zips(self):
        good = self.zipped([("one", b"abc" * 50), ("two", b"x")])
        source = random.Random(2)
        for _ in range(3000):
            data = bytearray(good)
            for _ in range(source.randint(1, 4)):
                data[source.randrange(len(data))] = source.randrange(256)
            path = self.written("x.zip", bytes(data[: source.randint(1, len(data))]))
            try:
                with archives.Zip([path]) as archive:
                    for name in archive.members:
                        archive.read(name)
            except Refused:
                continue

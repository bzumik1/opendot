import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

import libfdt

from check_boot_a import LIMIT, check


class BootFitTests(unittest.TestCase):
    blob = None

    def setUp(self):
        if self.blob is None:
            self.skipTest('run this file with the two-image boot_a FIT as its argument')
        self.fit = libfdt.Fdt(self.blob)

    def test_artifact(self):
        self.assertEqual(check(self.blob), 2)

    def test_size(self):
        self.fit.resize(LIMIT)
        self.assertEqual(check(self.fit.as_bytearray()), 2)
        self.fit.resize(LIMIT + 1)
        with self.assertRaisesRegex(ValueError, "exceeds"):
            check(self.fit.as_bytearray())

    def test_truncation(self):
        with self.assertRaisesRegex(ValueError, "malformed"):
            check(self.blob[:-1])

    def test_header(self):
        self.fit.setprop_u32(0, "#address-cells", 2)
        with self.assertRaisesRegex(ValueError, "address cell"):
            check(self.fit.as_bytearray())
        self.fit.setprop_u32(0, "#address-cells", 1)
        self.fit.setprop(0, "timestamp", bytes(2))
        with self.assertRaisesRegex(ValueError, "timestamp"):
            check(self.fit.as_bytearray())

    def test_default_and_trailing_data(self):
        node = self.fit.path_offset("/configurations")
        self.fit.setprop_str(node, "default", "conf-1")
        with self.assertRaisesRegex(ValueError, "default"):
            check(self.fit.as_bytearray())
        with self.assertRaisesRegex(ValueError, "trailing"):
            check(self.blob + bytes(1))

    def test_hashes(self):
        for role in ("kernel", "fdt"):
            with self.subTest(role=role):
                fit = libfdt.Fdt(self.blob)
                node = fit.path_offset(f"/images/{role}-1/hash-1")
                fit.setprop(node, "value", bytes(32))
                with self.assertRaisesRegex(ValueError, f"invalid {role}"):
                    check(fit.as_bytearray())

    def test_configurations(self):
        path = "/configurations/cannoli-pvt-plastic-recovery"
        node = self.fit.path_offset(path)
        self.fit.setprop_str(node, "kernel", "kernel-2")
        with self.assertRaisesRegex(ValueError, "wrong kernel"):
            check(self.fit.as_bytearray())
        self.fit.del_node(node)
        with self.assertRaisesRegex(ValueError, "15 cannoli"):
            check(self.fit.as_bytearray())

    def test_addresses(self):
        for role, prop in (("kernel", "load"), ("kernel", "entry"), ("fdt", "load")):
            with self.subTest(role=role, prop=prop):
                fit = libfdt.Fdt(self.blob)
                fit.setprop_u32(fit.path_offset(f"/images/{role}-1"), prop, 0)
                with self.assertRaisesRegex(ValueError, "unexpected"):
                    check(fit.as_bytearray())

    def test_extra_ramdisk(self):
        self.fit.resize(len(self.blob) + 128)
        self.fit.add_subnode(self.fit.path_offset("/images"), "ramdisk-1")
        with self.assertRaisesRegex(ValueError, "unexpected image set"):
            check(self.fit.as_bytearray())

    def test_inputs(self):
        with TemporaryDirectory() as directory:
            source = Path(directory) / "source"
            for role, arg in (("kernel", "image"), ("fdt", "dtb")):
                node = self.fit.path_offset(f"/images/{role}-1")
                source.write_bytes(self.fit.getprop(node, "data"))
                self.assertEqual(check(self.blob, **{arg: source}), 2)
                source.write_bytes(b"bad")
                with self.assertRaisesRegex(ValueError, "differs from input"):
                    check(self.blob, **{arg: source})


if __name__ == "__main__":
    BootFitTests.blob = bytearray(Path(sys.argv.pop(1)).read_bytes())
    unittest.main()

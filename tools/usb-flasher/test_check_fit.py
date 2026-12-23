#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
BUILD = Path(os.environ["OPENDOT_KIT_BUILD"])
KIT = Path(os.environ["OPENDOT_KIT_DIR"])
UBI0 = "partition@340000"


class CheckFitTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.work = Path(self.directory.name)
        tools = BUILD / "target/usr/sbin"
        self.extras = {f"/usr/sbin/{name}": tools / name for name in (
            "ubiupdatevol", "ubidetach", "ubinfo", "nanddump", "nandwrite", "flash_erase")}
        self.extras.update({"/usr/sbin/sha256sum": HERE / "sha256sum.sh", "/usr/sbin/reboot_arg": KIT / "reboot_arg",
                            "/usr/sbin/opendot-flash": HERE / "opendot-flash.sh"})
        self.dtb = KIT / "mt8519-amazon-cannoli-flasher.dtb"
        self.image = BUILD / "images/cannoli-612-Image"
        self.deadman = "0"

    def check(self):
        fit = self.work / "test.itb"
        command = [HERE.parent / "make-ram-linux-fit.sh", "--image", self.image, "--dtb", self.dtb,
                   "--out", fit, "--deadman", self.deadman]
        for guest, host in self.extras.items():
            command += ["--extra-bin", f"{host}:{guest}"]
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
        return self.verdict(fit)

    def verdict(self, fit):
        result = subprocess.run([HERE / "check_fit.py", fit, BUILD, KIT / "reboot_arg"], check=False,
                                capture_output=True, text=True)
        return result.returncode, result.stdout + result.stderr

    def rejected(self, reason, result):
        self.assertEqual(result[0], 1, result[1])
        self.assertIn("check_fit: REJECTED: ", result[1])
        self.assertIn(reason, result[1])

    def partitions(self):
        text = subprocess.check_output(["dtc", "-q", "-I", "dtb", "-O", "dts", self.dtb], text=True)
        path = []
        for line in text.splitlines():
            line = line.strip()
            if line.endswith("{"):
                path.append(line[:-1].strip())
                if path[-1] == UBI0:
                    return "/" + "/".join(path[1:-1])
            elif line == "};":
                path.pop()
        self.fail("no partitions")

    def test_the_same_inputs_give_the_same_fit(self):
        self.assertEqual(self.check()[0], 0)
        self.assertEqual((self.work / "test.itb").read_bytes(), (KIT / "opendot-usb-flasher.itb").read_bytes())

    def test_missing_tool(self):
        for name in ("nanddump", "nandwrite", "flash_erase", "ubiupdatevol", "reboot_arg", "opendot-flash"):
            with self.subTest(name):
                self.setUp()
                del self.extras["/usr/sbin/" + name]
                self.rejected("the overlay has other files", self.check())

    def test_extra_file(self):
        self.extras["/usr/sbin/other"] = HERE / "sha256sum.sh"
        self.rejected("the overlay has other files", self.check())

    def test_deadman(self):
        self.deadman = "300"
        self.rejected("--deadman 0", self.check())

    def test_changed_tool(self):
        changed = self.work / "opendot-flash"
        changed.write_bytes((HERE / "opendot-flash.sh").read_bytes() + b"\n")
        self.extras["/usr/sbin/opendot-flash"] = changed
        self.rejected("usr/sbin/opendot-flash differs", self.check())

    def test_read_only_dtb(self):
        dtb = self.work / "read-only.dtb"
        shutil.copy(self.dtb, dtb)
        subprocess.run(["fdtput", dtb, f"{self.partitions()}/{UBI0}", "read-only"], check=True)
        self.dtb = dtb
        self.rejected("writable partitions: []", self.check())

    def test_second_writable_partition(self):
        parent = self.partitions()
        other = next(name for name in subprocess.check_output(["fdtget", "-l", self.dtb, parent], text=True).split()
                     if name != UBI0)
        dtb = self.work / "open.dtb"
        shutil.copy(self.dtb, dtb)
        subprocess.run(["fdtput", "-d", dtb, f"{parent}/{other}", "read-only"], check=True)
        self.dtb = dtb
        self.rejected("writable partitions: ", self.check())

    def test_other_dtb_change(self):
        dtb = self.work / "changed.dtb"
        shutil.copy(self.dtb, dtb)
        subprocess.run(["fdtput", "-t", "s", dtb, "/", "model", "other"], check=True)
        self.dtb = dtb
        self.rejected("the DTB differs", self.check())

    def test_other_kernel(self):
        image = self.work / "Image"
        image.write_bytes(self.image.read_bytes() + bytes(8))
        self.image = image
        self.rejected("the kernel is not the one of the build", self.check())

    def test_damaged_fit(self):
        data = bytearray((KIT / "opendot-usb-flasher.itb").read_bytes())
        data[len(data) // 2] ^= 1
        fit = self.work / "damaged.itb"
        fit.write_bytes(data)
        self.rejected("wrong /images/", self.verdict(fit))

    def test_guarded_kernel_is_not_packed(self):
        build = self.work / "build"
        (build / "images").mkdir(parents=True)
        (build / "target").symlink_to(BUILD / "target")
        shutil.copy(BUILD / "images/mt8519-amazon-cannoli-ro.dtb", build / "images")
        (build / "images/cannoli-612-Image").write_bytes(self.image.read_bytes() + b"opendot_guard\0")
        result = subprocess.run([HERE / "build.sh", build, self.work / "out"], check=False, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("has the slot write guard", result.stderr)


if __name__ == "__main__":
    unittest.main()

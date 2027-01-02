#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import copy
import importlib.util
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
TOOL = REPO / "tools" / "usb-ids.py"
BOARD = REPO / "bootloader" / "u-boot" / "src" / "board" / "opendot" / "cannoli"
spec = importlib.util.spec_from_file_location("usb_ids", TOOL)
usb_ids = importlib.util.module_from_spec(spec)
spec.loader.exec_module(usb_ids)
SHIPPED = json.loads(usb_ids.PLAN.read_text(encoding="utf-8"))


def run(mode, plan):
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "plan.json"
        path.write_text(json.dumps(plan), encoding="utf-8")
        return subprocess.run(
            [sys.executable, "-IB", str(TOOL), mode, str(path)], capture_output=True, text=True
        )


def changed(part, name, value):
    plan = copy.deepcopy(SHIPPED)
    if name is None:
        plan["usb"][part] = value
    else:
        plan["usb"][part][name] = value
    return plan


class UsbIds(unittest.TestCase):
    def test_shipped_plan(self):
        self.assertEqual(
            SHIPPED["usb"],
            {
                "serial": "OPENDOT-INSTALLER",
                "loader": {"vendorId": 4617, "productId": 1},
                "installer": {"vendorId": 4617, "productId": 2},
            },
        )
        result = run("cmdline", SHIPPED)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout,
            "g_serial.idVendor=0x1209 g_serial.idProduct=0x0002 "
            "g_serial.iSerialNumber=OPENDOT-INSTALLER\n",
        )

    def test_loader_serial(self):
        text = (BOARD / "telemetry.c").read_text(encoding="utf-8")
        found = re.findall(
            r'#define OD_TEL_VARIANT "web-loader"\n#define OD_TEL_SERIAL "([^"]*)"', text
        )
        self.assertEqual(found, [SHIPPED["usb"]["serial"]])

    def test_numbers_live_in_one_place(self):
        value = re.compile(r"0x1209|\b1209:000[0-9a-f]\b|\b4617\b", re.IGNORECASE)
        skip = {"node_modules", "target", "out", "dist", "dist-test"}
        knows_test_range = {
            REPO / "tools/opendot-flasher/src/core/plan.rs",
            REPO / "web-flasher/scripts/check-lib.ts",
            REPO / "web-flasher/test/unit/check-dist.test.ts",
            REPO / "web-flasher/test/unit/plan.test.ts",
        }
        expects_shipped = {REPO / "web-flasher/e2e/usb.spec.ts"}
        allowed = {TOOL, Path(__file__).resolve(), usb_ids.PLAN} | knows_test_range | expects_shipped
        found = []
        for top in ("bootloader", "buildroot", "tools", "web-flasher"):
            for path in (REPO / top).rglob("*"):
                if skip & set(path.relative_to(REPO).parts) or path in allowed:
                    continue
                if path.suffix not in {".c", ".h", ".sh", ".py", ".ts", ".tsx", ".mjs", ".rs", ".mk", ".config", ".fragment"}:
                    continue
                if value.search(path.read_text(encoding="utf-8", errors="replace")):
                    found.append(str(path.relative_to(REPO)))
        self.assertEqual(found, [])

    def test_release_is_stopped_by_test_numbers(self):
        result = run("release", SHIPPED)
        self.assertEqual(result.returncode, 1)
        self.assertIn("loader 1209:0001, installer 1209:0002", result.stderr)
        one = changed("loader", None, {"vendorId": 0x1209, "productId": 0xBEE1})
        result = run("release", one)
        self.assertEqual(result.returncode, 1)
        self.assertNotIn("loader", result.stderr)
        self.assertIn("installer 1209:0002", result.stderr)
        both = copy.deepcopy(one)
        both["usb"]["installer"] = {"vendorId": 0x1209, "productId": 0xBEE2}
        self.assertEqual(run("release", both).returncode, 0)
        for product, stopped in ((0x0010, True), (0x0011, False)):
            both["usb"]["installer"]["productId"] = product
            self.assertEqual(run("release", both).returncode, int(stopped), hex(product))

    def test_numbers_of_the_installed_system_are_refused(self):
        self.assertEqual(SHIPPED["device"]["serial"], {"vendor": 0x0525, "product": 0xA4A7})
        moved = copy.deepcopy(SHIPPED)
        moved["device"]["serial"] = {"vendor": 0x1209, "product": 0xBEE3}
        for part in usb_ids.PARTS:
            for base, vendor, product in (
                (SHIPPED, 0x0525, 0xA4A7),
                (moved, 0x0525, 0xA4A7),
                (moved, 0x1209, 0xBEE3),
            ):
                plan = copy.deepcopy(base)
                for other, number in zip(usb_ids.PARTS, (0xBEE1, 0xBEE2)):
                    plan["usb"][other] = {"vendorId": 0x1209, "productId": number}
                self.assertEqual(run("release", plan).returncode, 0)
                plan["usb"][part] = {"vendorId": vendor, "productId": product}
                for mode in ("cmdline", "release"):
                    result = run(mode, plan)
                    self.assertEqual(result.returncode, 1, (part, mode))
                    self.assertIn("numbers of the installed system", result.stderr)

    def test_bad_values_are_refused(self):
        plans = [{}, {"usb": None}, {"usb": SHIPPED["usb"]}]
        for serial in ("", "opendot", "OPENDOT INSTALLER", 'A" B', "A" * 32, "-A", 5, "A\n"):
            plans.append(changed("serial", None, serial))
        for value in (0, 65536, -1, 1.0, True, "4617", None):
            plans.append(changed("installer", "vendorId", value))
            plans.append(changed("loader", "productId", value))
        plans.append(changed("installer", None, SHIPPED["usb"]["loader"]))
        plans.append(changed("installer", None, {"vendorId": 1}))
        plans.append(changed("installer", "extra", 1))
        extra = copy.deepcopy(SHIPPED)
        extra["usb"]["other"] = 1
        plans.append(extra)
        for plan in plans:
            for mode in ("cmdline", "release"):
                result = run(mode, plan)
                self.assertEqual(result.returncode, 1, plan.get("usb"))
                self.assertEqual(result.stdout, "")
                self.assertIn("usb-ids:", result.stderr)


if __name__ == "__main__":
    unittest.main()

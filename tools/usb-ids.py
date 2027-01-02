#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import json
import re
import sys
from pathlib import Path

PLAN = Path(__file__).resolve().parent.parent / "web-flasher" / "shared" / "plan.json"
TEST_VENDOR = 0x1209
TEST_PRODUCTS = range(0x0000, 0x0011)
INSTALLED = (0x0525, 0xA4A7)
SERIAL = re.compile(r"[A-Z0-9][A-Z0-9-]{0,30}")
PARTS = ("loader", "installer")


def load(path):
    plan = json.loads(Path(path).read_text(encoding="utf-8"))
    usb = plan.get("usb")
    if not isinstance(usb, dict) or set(usb) != {"serial", *PARTS}:
        raise ValueError("usb must have exactly serial, loader and installer")
    if not isinstance(usb["serial"], str) or not SERIAL.fullmatch(usb["serial"]):
        raise ValueError("usb.serial must be 1 to 31 capital letters, digits or hyphens")
    pairs = set()
    for part in PARTS:
        ids = usb[part]
        if not isinstance(ids, dict) or set(ids) != {"vendorId", "productId"}:
            raise ValueError(f"usb.{part} must have exactly vendorId and productId")
        for name, value in ids.items():
            if type(value) is not int or not 1 <= value <= 0xFFFF:
                raise ValueError(f"usb.{part}.{name} must be a number from 1 to 65535")
        pairs.add((ids["vendorId"], ids["productId"]))
    if len(pairs) != len(PARTS):
        raise ValueError("the loader and the installer must have different numbers")
    try:
        installed = (plan["device"]["serial"]["vendor"], plan["device"]["serial"]["product"])
    except (KeyError, TypeError):
        raise ValueError("device.serial must have the numbers of the installed system") from None
    if pairs & {INSTALLED, installed}:
        raise ValueError("the loader and the installer must not have the numbers of the installed system")
    return usb


def test_numbers(usb):
    return [
        f"{part} {usb[part]['vendorId']:04x}:{usb[part]['productId']:04x}"
        for part in PARTS
        if usb[part]["vendorId"] == TEST_VENDOR and usb[part]["productId"] in TEST_PRODUCTS
    ]


def cmdline(usb):
    ids = usb["installer"]
    return (
        f"g_serial.idVendor=0x{ids['vendorId']:04x} "
        f"g_serial.idProduct=0x{ids['productId']:04x} "
        f"g_serial.iSerialNumber={usb['serial']}"
    )


def main(argv):
    if len(argv) not in (2, 3) or argv[1] not in ("cmdline", "release"):
        print("usage: usb-ids.py cmdline|release [PLAN]", file=sys.stderr)
        return 2
    try:
        usb = load(argv[2] if len(argv) == 3 else PLAN)
    except (OSError, ValueError) as error:
        print(f"usb-ids: {error}", file=sys.stderr)
        return 1
    if argv[1] == "cmdline":
        print(cmdline(usb))
        return 0
    found = test_numbers(usb)
    if found:
        print(
            f"usb-ids: a release must not carry USB numbers for private tests: {', '.join(found)}",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import hashlib
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import unittest

import make_record

REPO = Path(__file__).resolve().parents[2]
ORACLE = os.environ.get("OPENDOT_ORACLE")


def system(size, used, tail=b""):
    data = bytearray(hashlib.shake_256(b"system").digest(size))
    data[:4] = b"hsqs"
    struct.pack_into("<Q", data, 40, used)
    return bytes(data) + tail


def golden():
    source = (REPO / "bootctl/src/record.rs").read_text()
    block = re.search(r"const GOLDEN: \[u8; 64\] = \[(.*?)\];", source, re.S).group(1)
    return bytes(int(value, 0) for value in block.replace("\n", " ").split(",") if value.strip())


class RecordTest(unittest.TestCase):
    def test_golden_fields(self):
        builds = {"a": bytes.fromhex("6745230100000000"), "b": bytes.fromhex("efcdab8900000000")}
        mine, theirs = make_record.record(7, "b", "ab", builds), golden()
        self.assertEqual(mine[:16] + mine[24:60], theirs[:16] + theirs[24:60])
        self.assertEqual(mine[16:24], bytes(8))
        self.assertEqual(make_record.zlib.crc32(theirs[:60]).to_bytes(4, "little"), theirs[60:])

    def test_image(self):
        data = make_record.image(make_record.record(8, "b", "b", {"b": bytes(8)}))
        self.assertEqual(len(data), 516096)
        self.assertEqual(data[:258048], data[258048:])
        self.assertEqual(data[64:258048], b"\xff" * (258048 - 64))

    def test_refusals(self):
        for arguments in ((0, "a", "a", {"a": bytes(8)}), (0xFFFFFFFF, "a", "a", {"a": bytes(8)}),
                          (8, "a", "b", {"b": bytes(8)}), (8, "b", "ab", {"b": bytes(8)}),
                          (8, "b", "b", {"a": bytes(8), "b": bytes(8)})):
            with self.assertRaises(ValueError):
                make_record.record(*arguments)

    def test_build_id(self):
        data = system(8192, 8000)
        self.assertEqual(make_record.build_id(data), hashlib.sha256(data).digest()[:8])
        self.assertEqual(make_record.build_id(data + b"\xff" * 4096), hashlib.sha256(data).digest()[:8])
        for wrong in (system(8192, 8000, b"x"), system(8192, 9000), b"hsqs", b"\xd0\x0d\xfe\xed" + data[4:]):
            with self.assertRaises(ValueError):
                make_record.build_id(wrong)

    def test_command(self):
        with tempfile.TemporaryDirectory() as directory:
            sqfs, out = Path(directory, "b.sqfs"), Path(directory, "record")
            sqfs.write_bytes(system(8192, 8000))
            command = [sys.executable, make_record.__file__, "--seq", "8", "--active", "b", "--system-b", sqfs, out]
            subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
            wanted = make_record.record(8, "b", "b", {"b": make_record.build_id(sqfs.read_bytes())})
            self.assertEqual(out.read_bytes(), make_record.image(wanted))
            again = subprocess.run(command, check=False, capture_output=True)
            self.assertNotEqual(again.returncode, 0)

    @unittest.skipUnless(ORACLE, "OPENDOT_ORACLE is not set")
    def test_u_boot_reads_it(self):
        ids = {"a": bytes(range(1, 9)), "b": bytes(range(9, 17))}
        for active, bootable, flags in (("a", "a", 5), ("b", "b", 6), ("a", "ab", 7), ("b", "ab", 7)):
            for seq in (1, 8, 0x80000000, 0xFFFFFFFE):
                data = make_record.record(seq, active, bootable, {slot: ids[slot] for slot in bootable})
                lines = f"P {data.hex()}\nB 1 0 0 3 {data.hex()} {data.hex()}\n"
                parsed, boot = subprocess.run([ORACLE], input=lines, check=True, capture_output=True,
                                              text=True).stdout.splitlines()
                self.assertEqual(parsed, f"1 {seq} {'ab'.index(active)} {flags} 3")
                self.assertEqual(boot.split()[3], str("ab".index(active)))
                self.assertEqual(boot.split()[6], "1")


if __name__ == "__main__":
    unittest.main()

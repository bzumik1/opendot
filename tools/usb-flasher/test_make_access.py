#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import base64
import hashlib
from pathlib import Path
import struct
import tempfile
import unittest

import make_access

LOGIN = make_access.public_line(bytes(range(32)))


class AccessTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()

    def test_files(self):
        folder = self.root / "new"
        public = make_access.make(folder, "test network", "correct horse", LOGIN.strip() + " a comment\n")
        names = {str(path.relative_to(folder)): path.stat().st_mode & 0o777 for path in folder.rglob("*")}
        self.assertEqual(names, {"access": 0o700, "access/wpa_supplicant.conf": 0o600, "access/authorized_keys": 0o600,
                                 "access/dropbear_ed25519_host_key": 0o600, "host.pub": 0o600})
        self.assertEqual((folder / "access/authorized_keys").read_text(), LOGIN)
        self.assertEqual((folder / "host.pub").read_text(), public)
        wifi = (folder / "access/wpa_supplicant.conf").read_text()
        self.assertIn(f"ssid={b'test network'.hex()}\n", wifi)
        self.assertNotIn("correct horse", wifi)
        host = (folder / "access/dropbear_ed25519_host_key").read_bytes()
        self.assertEqual((len(host), host[:19]), (83, struct.pack(">I", 11) + b"ssh-ed25519" + struct.pack(">I", 64)))
        self.assertEqual(base64.b64decode(public.split()[1])[-32:], host[-32:])

    def test_two_units_have_two_keys(self):
        self.assertNotEqual(*(make_access.make(self.root / name, "net", "12345678", LOGIN) for name in "ab"))

    def test_psk_of_the_standard(self):
        self.assertIn("psk=f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e\n",
                      make_access.profile("IEEE", "password"))

    def test_refusals(self):
        short = "ssh-ed25519 " + base64.b64encode(b"short").decode()
        for ssid, phrase, login in (
                ("", "12345678", LOGIN), ("x" * 33, "12345678", LOGIN), ("net", "1234567", LOGIN),
                ("net", "1" * 64, LOGIN), ("net", "p\u00e4sswords", LOGIN), ("net", "12345678", ""),
                ("net", "12345678", LOGIN + LOGIN), ("net", "12345678", LOGIN.replace("ed25519", "rsa")),
                ("net", "12345678", short), ("net", "12345678", "restrict " + LOGIN), ("a\0b", "12345678", LOGIN)):
            with self.subTest(ssid=ssid, phrase=phrase, login=login), self.assertRaises(ValueError):
                make_access.make(self.root / "refused", ssid, phrase, login)
            self.assertFalse((self.root / "refused").exists())

    def test_places(self):
        (self.root / "repo/.git").mkdir(parents=True)
        (self.root / "repo/deep").mkdir()
        with self.assertRaises(ValueError):
            make_access.make(self.root / "repo/deep/new", "net", "12345678", LOGIN)
        make_access.make(self.root / "once", "net", "12345678", LOGIN)
        before = hashlib.sha256((self.root / "once/access/dropbear_ed25519_host_key").read_bytes()).digest()
        with self.assertRaises(FileExistsError):
            make_access.make(self.root / "once", "net", "12345678", LOGIN)
        self.assertEqual(before, hashlib.sha256((self.root / "once/access/dropbear_ed25519_host_key").read_bytes()).digest())


if __name__ == "__main__":
    unittest.main()

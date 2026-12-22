#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import unittest

from scan import problems


class ScanTest(unittest.TestCase):
    def test_found(self):
        for text, label in ((":".join(["0a"] * 6), "a MAC address"), ("-".join(["0A"] * 6), "a MAC address"),
                            ("192.168" + ".1.2", "a private IPv4 address"), ("10.0" + ".0.7", "a private IPv4 address"),
                            ("172.31" + ".0.7", "a private IPv4 address"), ("100.100" + ".0.7", "a private IPv4 address"),
                            ("G" + "0A1" * 5, "a device serial number"), ("ssh-ed25519 " + "AAAA" * 17, "a public SSH key"),
                            ("-----BEGIN OPENSSH " + "PRIVATE KEY-----", "a private key"), ("ghp_" + "a" * 36, "a token")):
            self.assertEqual(problems("a.sh", f"x {text} y".encode()), [label], text)

    def test_binaries(self):
        self.assertEqual(problems("a.itb", b"text"), ["a binary or key file"])
        self.assertEqual(problems("a", b"\xd0\x0d\xfe\xed"), ["binary content"])
        self.assertEqual(problems("a", b"a\0b"), ["binary content"])

    def test_allowed(self):
        for text in ("6.12.120", "partition@340000", "172.32.0.1", "0x44410000", "127.0.0.1", "00:17 CET"):
            self.assertEqual(problems("a.md", text.encode()), [], text)


if __name__ == "__main__":
    unittest.main()

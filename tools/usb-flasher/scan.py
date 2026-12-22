#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
from pathlib import Path
import re
import sys

SUFFIXES = {".bin", ".cpio", ".dtb", ".dump", ".elf", ".img", ".itb", ".key", ".pem", ".seed", ".sqfs", ".tar"}
PATTERNS = {
    "a MAC address": r"(?i)(?<![0-9a-f:])[0-9a-f]{2}(?:[:-][0-9a-f]{2}){5}(?![0-9a-f:])",
    "a private IPv4 address": r"(?<![\d.])(?:10\.\d+|192\.168|172\.(?:1[6-9]|2\d|3[01])|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7]))\.\d+\.\d+(?![\d.])",
    "a device serial number": r"\bG[0-9A-Z]{15}\b",
    "a private key": r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
    "a public SSH key": r"ssh-ed25519 AAAA[A-Za-z0-9+/]{40}",
    "a token": r"\b(?:gh[opsur]_[A-Za-z0-9]{20}|eyJ[A-Za-z0-9_-]{20}|sk-[A-Za-z0-9-]{20})",
}


def problems(name, data):
    if Path(name).suffix in SUFFIXES:
        return ["a binary or key file"]
    try:
        text = data.decode()
    except UnicodeDecodeError:
        return ["binary content"]
    if "\0" in text:
        return ["binary content"]
    return [label for label, pattern in PATTERNS.items() if re.search(pattern, text)]


def main():
    if len(sys.argv) < 2:
        sys.exit("scan: no files")
    found = [f"{name}: {problem}" for name in sys.argv[1:] for problem in problems(name, Path(name).read_bytes())]
    if found:
        sys.exit("scan: REJECTED: " + "; ".join(found))
    print(f"scan: {len(sys.argv) - 1} files without binaries, addresses, serial numbers, keys or tokens")


if __name__ == "__main__":
    main()

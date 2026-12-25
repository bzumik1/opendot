#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
import base64
import getpass
import hashlib
from pathlib import Path
import os
import re
import struct
import subprocess
import sys

KIND = b"ssh-ed25519"
SEED = bytes.fromhex("302e020100300506032b657004220420")
PUBLIC = bytes.fromhex("302a300506032b6570032100")


def field(data):
    return struct.pack(">I", len(data)) + data


def public_line(public):
    return f"ssh-ed25519 {base64.b64encode(field(KIND) + field(public)).decode()}\n"


def login(text):
    lines = [line for line in text.splitlines() if line.strip()]
    if len(lines) != 1:
        raise ValueError("the login file does not hold exactly one public key")
    words = lines[0].split()
    if len(words) < 2 or words[0] != KIND.decode():
        raise ValueError("the login key is not a plain ssh-ed25519 public key")
    data = base64.b64decode(words[1], validate=True)
    if data[:-32] != field(KIND) + struct.pack(">I", 32) or len(data) != 51:
        raise ValueError("the login key is damaged")
    return public_line(data[-32:])


def profile(ssid, phrase):
    name = ssid.encode()
    if not 1 <= len(name) <= 32 or b"\0" in name:
        raise ValueError("the network name must have 1 to 32 bytes")
    if not re.fullmatch(r"[ -~]{8,63}", phrase):
        raise ValueError("the password must have 8 to 63 ASCII characters")
    key = hashlib.pbkdf2_hmac("sha1", phrase.encode(), name, 4096, 32)
    return ("ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\n"
            f"ssid={name.hex()}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk={key.hex()}\n}}\n")


def host_key(openssl):
    def call(*arguments, data=None):
        return subprocess.run([openssl, *arguments], input=data, check=True, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL).stdout
    private = call("genpkey", "-algorithm", "ed25519", "-outform", "DER")
    public = call("pkey", "-inform", "DER", "-pubout", "-outform", "DER", data=private)
    if private[:16] != SEED or len(private) != 48 or public[:12] != PUBLIC or len(public) != 44:
        raise ValueError("openssl made a key of an unexpected form")
    return field(KIND) + field(private[16:] + public[12:]), public_line(public[12:])


def outside_git(path):
    return not any((folder / ".git").exists() for folder in (path, *path.parents))


def make(folder, ssid, phrase, login_text):
    folder = Path(os.path.abspath(folder))
    if not outside_git(folder.parent.resolve()):
        raise ValueError("the folder lies inside a git work tree")
    wifi, users = profile(ssid, phrase), login(login_text)
    private, public = host_key(os.environ.get("OPENSSL", "openssl"))
    if public == users:
        raise ValueError("the login key is the host key")
    folder.mkdir(mode=0o700)
    (folder / "access").mkdir(mode=0o700)
    for name, data in (("access/wpa_supplicant.conf", wifi.encode()), ("access/authorized_keys", users.encode()),
                       ("access/dropbear_ed25519_host_key", private), ("host.pub", public.encode())):
        with open(os.open(folder / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as out:
            out.write(data)
    return public


def main():
    parser = argparse.ArgumentParser(description="Make the Wi-Fi, login and host key files of a new unit")
    parser.add_argument("login", type=Path, help="public half of the SSH key that may log in")
    parser.add_argument("folder", type=Path, help="new folder outside every repository")
    arguments = parser.parse_args()
    ssid = input("Wi-Fi network name: ")
    phrase = getpass.getpass("Wi-Fi password: ")
    if getpass.getpass("Wi-Fi password again: ") != phrase:
        raise ValueError("the two passwords differ")
    print("host key of the new unit: " + make(arguments.folder, ssid, phrase, arguments.login.read_text()), end="")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        reason = error.strerror if isinstance(error, OSError) else error
        sys.exit(f"make_access: {reason}")
    except subprocess.CalledProcessError:
        sys.exit("make_access: openssl failed")

#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import base64
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE / "lab"))
from check_fit import OFFERED
from make_fixtures import LEB, access_files, container, containers, half, noise, pairs, packed, ssh_key, stamped
import transfer

BARE = "awk cat chmod dd dirname find grep mkdir mount mv rm sha256sum sleep sort tr umount".split()
SCRIPT = (HERE / "opendot-flash.sh").read_text()
REASONS = {
    "uboot-v1": "declares anti-rollback-version 1",
    "uboot-v3": "declares anti-rollback-version 3",
    "uboot-v258": "declares anti-rollback-version 258",
    "uboot-no-version": "has no anti-rollback-version in /configurations/conf-1",
    "uboot-version-in-image": "has no anti-rollback-version in /configurations/conf-1",
    "uboot-second-v3": "declares anti-rollback-version 3 in /configurations/conf-2",
    "uboot-second-none": "has no anti-rollback-version in /configurations/conf-2",
    "uboot-image-v3": "declares anti-rollback-version 3 in /images/kernel-1",
    "uboot-other-name": "has no /configurations/conf-1",
    "uboot-long-version": "has an anti-rollback-version of 8 bytes",
    "uboot-twice": "declares anti-rollback-version 3 in /configurations/conf-1",
    "uboot-late": "damaged FIT property",
    "uboot-behind": "has data behind its FIT",
    "uboot-cut": "is cut, its FIT has",
    "uboot-structure": "damaged FIT structure",
    "uboot-hash": "is damaged, /images/kernel-1/hash-1 is wrong",
    "uboot-noise": "REFUSED",
    "stamp-v3": "declares anti-rollback-version 3",
    "stamp-letter": "without a slot",
    "stamp-zero": "without a sequence",
    "stamp-label": "damaged label",
    "stamp-no-label": "damaged label",
    "stamp-id": "whose id does not belong to this loader",
    "stamp-twice": "more than one slot stamp",
    "stamp-hash": "is damaged, /images/kernel-1/hash-1 is wrong",
    "stamp-broken": "is damaged, /images/kernel-1/hash-1 is wrong",
    "stamp-no-hash": "has no hash of its loader",
    "stamp-outside": "has a slot stamp outside its loader",
    "stamp-second": "foreign node /configurations/conf-2",
    "stamp-fdt": "foreign property /configurations/conf-1:fdt",
    "stamp-image": "not an ARM64 image",
    "stamp-offset": "foreign property /images/kernel-1:data-offset",
    "stamp-position": "foreign property /images/kernel-1:data-position",
    "stamp-size": "foreign property /images/kernel-1:data-size",
    "stamp-elsewhere": "foreign property /images/kernel-1:anti-rollback-version",
    "stamp-md5": "a hash that is not sha256, sha1 or crc32",
    "stamp-nested": "foreign node /images/kernel-1/hash-0/inner",
    "stamp-same-node": "has a slot stamp and /images/kernel-1/hash-1 twice",
    "stamp-same-property": "has a slot stamp and /images/kernel-1:description twice",
    "stamp-no-branch": "does not begin with a branch into itself",
    "stamp-near-branch": "does not begin with a branch into itself",
    "stamp-far-branch": "does not begin with a branch into itself",
    "stamp-back-branch": "does not begin with a branch into itself",
}


class Library(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.work = Path(tempfile.mkdtemp())
        cls.addClassCleanup(shutil.rmtree, cls.work)
        busybox = shutil.which("busybox")
        applets = subprocess.run([busybox, "--list"], check=True, capture_output=True, text=True).stdout.split()
        cls.bin = cls.work / "bin"
        cls.bin.mkdir()
        for name in ("busybox", *BARE):
            (cls.bin / name).symlink_to(busybox)
        cls.used = {*re.findall(r"\bbusybox ([a-z0-9]+)", SCRIPT), "md5sum", "sha1sum"}
        cls.absent = cls.used - set(applets)
        head, tail = SCRIPT.split("\ncommand=${1:-}\n")
        cls.library = cls.work / "library.sh"
        cls.library.write_text(head.replace("\nRUN=/run/opendot-flash\n", f"\nRUN={cls.work}/run\n"))

    def run_shell(self, *arguments):
        return subprocess.run([self.bin / "busybox", "ash", "-c", '. "$0"; "$@"', self.library, *map(str, arguments)],
                              check=False, cwd=self.work, env={"PATH": str(self.bin)}, capture_output=True, text=True)

    def run_script(self, script, *arguments):
        return subprocess.run([self.bin / "busybox", "ash", "-c", '. "$0"; ' + script, self.library, *map(str, arguments)],
                              check=False, cwd=self.work, env={"PATH": str(self.bin)}, capture_output=True, text=True)

    def refused(self, reason, *arguments):
        result = self.run_shell(*arguments)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(reason, result.stderr)
        self.assertNotIn("not found", result.stderr)
        return result


class LoaderTest(Library):
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        for name, data in {"plain": packed(container("plain")), "bare": packed(container("bare", hashes=())),
                           **containers(), **stamped(), **pairs()}.items():
            (cls.work / name).write_bytes(data)

    def test_the_host_busybox_has_every_applet(self):
        self.assertEqual(self.absent, set())

    def test_the_installer_system_has_every_applet(self):
        self.assertGreater(len(self.used), 20)
        self.assertEqual(self.used - set(OFFERED["applets"]), set())

    def test_accepts_good_loaders(self):
        for name, slot, text in (("plain", "a", "no slot stamp"), ("plain", "b", "no slot stamp"),
                                 ("bare", "a", "it has no hash of its loader"), ("pair-a", "a", "slot a, sequence 5 label 0.5.0, id"),
                                 ("older-b", "b", "slot b, sequence 4 label 0123456789a, id")):
            with self.subTest(name, slot=slot):
                result = self.run_shell("check_loader", name, 4 * LEB, slot)
                self.assertEqual((result.returncode, result.stderr), (0, ""))
                self.assertIn(text, result.stdout)

    def test_refuses_bad_loaders(self):
        self.assertEqual(set(REASONS), {*containers(), *stamped()})
        for name, reason in REASONS.items():
            with self.subTest(name):
                self.refused(reason, "check_loader", name, 4 * LEB, "a")

    def test_refuses_the_wrong_slot(self):
        self.refused("is stamped for slot a, not for slot b", "check_loader", "pair-a", 4 * LEB, "b")
        self.refused("is stamped for slot b, not for slot a", "check_loader", "pair-b", 4 * LEB, "a")

    def test_pairs(self):
        for name in ("pair", "older"):
            result = self.run_shell("same_build", f"{name}-a", "a", f"{name}-b", "b")
            self.assertEqual((result.returncode, result.stderr), (0, ""))
            self.assertIn("one build for both slots", result.stdout)
        for first, second, reason in (("pair-a", "other-b", "differ in more than the slot"),
                                      ("pair-a", "later-b", "are different builds"), ("pair-a", "label-b", "are different builds"),
                                      ("pair-b", "pair-a", "is stamped for slot b, not for slot a"),
                                      ("pair-a", "plain", "plain has no slot stamp"), ("plain", "pair-b", "plain has no slot stamp")):
            with self.subTest(first, second=second):
                self.refused(reason, "same_build", first, "a", second, "b")

    def test_a_flipped_bit_anywhere_in_a_half_is_refused(self):
        data = half("pair", b"b")
        for number, offset in enumerate((60, 700, 100000, len(data.rstrip(b"\0")) - 20)):
            changed = bytearray(data)
            changed[offset] ^= 1
            path = self.work / f"flipped-{number}"
            path.write_bytes(changed)
            with self.subTest(offset):
                self.refused("", "same_build", "pair-a", "a", path, "b")


WPA, KEYS, HOST_KEY, MAC = (access_files()[name] for name in
                            ("wpa_supplicant.conf", "authorized_keys", "dropbear_ed25519_host_key", "wlan-mac"))
SECRET = "fixture-passphrase"


def keys(*names):
    return b"".join(ssh_key(name) for name in names)


def address(first):
    return bytes([first]) + noise("address", 5)


def written(data, separator=""):
    return (separator.join(f"{byte:02x}" for byte in data) + "\n").encode()


class AccessTest(Library):
    def folder(self, **changes):
        folder = self.work / "access"
        shutil.rmtree(folder, ignore_errors=True)
        folder.mkdir()
        files = dict(access_files())
        files.update({name.replace("__", "-").replace("_conf", ".conf"): data for name, data in changes.items()})
        for name, data in files.items():
            if data is not None:
                (folder / name).write_bytes(data)
        return folder

    def accepted(self, folder, names):
        result = self.run_script('check_access "$1"; echo "$access_names"', folder)
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.assertEqual(result.stdout.split(), names)

    def rejected(self, reason, name, data):
        folder = self.folder()
        (folder / name).write_bytes(data)
        result = self.refused(reason, "check_access", folder)
        said = (result.stdout + result.stderr).replace(str(folder / name), "")
        self.assertNotIn(SECRET, said)
        for line in data.decode("latin-1").splitlines():
            if len(line) > 11:
                self.assertNotIn(line[-12:], said)

    def test_accepts(self):
        names = ["wpa_supplicant.conf", "authorized_keys", "dropbear_ed25519_host_key"]
        self.assertIn(SECRET.encode(), WPA)
        self.accepted(self.folder(), [*names, "wlan-mac"])
        self.accepted(self.folder(wlan__mac=None), names)
        self.accepted(self.folder(wlan__mac=written(address(2), ":")), [*names, "wlan-mac"])
        self.accepted(self.folder(authorized_keys=keys("a", "b", "c", "d")), [*names, "wlan-mac"])
        self.accepted(self.folder(wpa_supplicant_conf=b"ctrl_interface=x\n  network={\n\tssid=\"n\"\n\tkey_mgmt=NONE\n  }\n" + b"#" * 65000 + b"\n"),
                      [*names, "wlan-mac"])

    def test_refuses_the_folder(self):
        for name in ("wpa_supplicant.conf", "authorized_keys", "dropbear_ed25519_host_key"):
            folder = self.folder()
            (folder / name).unlink()
            self.refused(f"has no {name}", "check_access", folder)
        for name in ("extra", ".hidden", "..twice"):
            folder = self.folder()
            (folder / name).write_bytes(b"x\n")
            self.refused("does not belong into userdata/techo5-linux", "check_access", folder)
        for name in ("wpa_supplicant.conf", "wlan-mac"):
            folder = self.folder()
            (folder / name).rename(self.work / "kept")
            (folder / name).symlink_to(self.work / "kept")
            self.refused("is not a regular file", "check_access", folder)
        folder = self.folder()
        (folder / "wlan-mac").unlink()
        (folder / "wlan-mac").mkdir()
        self.refused("is not a regular file", "check_access", folder)
        self.refused("is not a directory", "check_access", self.work / "nothing")
        (self.work / "link").symlink_to(self.folder())
        self.refused("is not a directory", "check_access", self.work / "link")

    def test_refuses_the_wifi_file(self):
        for data, reason in ((b"", "has 0 bytes"), (WPA + b"#" * 65536 + b"\n", "expected 1 to 65536"),
                             (WPA.replace(b"network", b"netwerk"), "no network block that is not disabled"),
                             (WPA.replace(b"ssid", b"sid"), "is not of a kind"),
                             (b"country=Czechia\n" + WPA, "line 1 is not of a kind"),
                             (WPA.replace(b"}\n", b""), "does not end"),
                             (WPA + b"network={\n", "does not end"),
                             *((b"network={\n" + lines + b"\n}\n", f"line {number} is not of a kind")
                               for lines, number in BAD_NETWORKS),
                             *((WPA + b"network={\n" + lines + b"\n}\n", f"line {number + WPA.count(b'\n')} is not of a kind")
                               for lines, number in BAD_NETWORKS),
                             (b"network = {\n" + GOOD_NETWORKS[0] + b"\n}\n", "line 1 is not of a kind"),
                             (b"network={\n" + GOOD_NETWORKS[0] + b"\n", "the network block of line 1 does not end"),
                             (b"network={\n" + GOOD_NETWORKS[0] + b"\n" + WPA[WPA.index(b"network"):], "the network block of line 1 does not end"),
                             (b"network={\n" + GOOD_NETWORKS[0] + b"\ndisabled=1\n}\n", "no network block that is not disabled"),
                             (b"network={\n" + GOOD_NETWORKS[0] + b"\nmode=2\n}\n", "no network block that is not disabled"),
                             (WPA.replace(b"psk", b"p\0k"), "holds a NUL or CR byte"),
                             (WPA.replace(b"\n", b"\r\n"), "holds a NUL or CR byte"),
                             (WPA.rstrip(b"\n"), "does not end with a newline")):
            with self.subTest(reason, size=len(data)):
                self.rejected(reason, "wpa_supplicant.conf", data)

    def test_accepts_the_networks(self):
        names = ["wpa_supplicant.conf", "authorized_keys", "dropbear_ed25519_host_key", "wlan-mac"]
        for lines in GOOD_NETWORKS:
            with self.subTest(lines):
                self.accepted(self.folder(wpa_supplicant_conf=b"network={\n" + lines + b"\n}\n"), names)
        self.accepted(self.folder(wpa_supplicant_conf=b"network={\n" + GOOD_NETWORKS[0] + b"\ndisabled=1\n}\n" + WPA), names)

    def test_refuses_the_keys(self):
        one = ssh_key("a")
        blob = base64.b64encode(noise("rsa", 51))
        for data, reason in ((keys("a", "b", "c", "d", "e"), "expected 81 to 324"),
                             (one.rstrip(b"\n"), "expected 81 to 324"),
                             (one.rstrip(b"\n") + b" x\n", "1 to 4 ssh-ed25519 keys"),
                             (b"no-pty " + one, "1 to 4 ssh-ed25519 keys"),
                             (b"ssh-ed25519 " + blob + b"\n", "1 to 4 ssh-ed25519 keys"),
                             (one.replace(b"ssh-ed25519 ", b"ssh-rsa     "), "1 to 4 ssh-ed25519 keys"),
                             (one[:37] + b"Q" + one[38:], "1 to 4 ssh-ed25519 keys"),
                             (one + b"\n", "1 to 4 ssh-ed25519 keys"),
                             (one[:-1] + b"\0\n" + one[1:], "holds a NUL or CR byte"),
                             (keys("a", "b", "a"), "has a key twice")):
            with self.subTest(reason, size=len(data)):
                self.rejected(reason, "authorized_keys", data)

    def test_refuses_the_host_key(self):
        for data, reason in ((HOST_KEY[:-1], "expected 83 to 83"), (HOST_KEY + b"x", "expected 83 to 83"),
                             (b"\1" + HOST_KEY[1:], "not an ed25519 host key"),
                             (HOST_KEY.replace(b"ed25519", b"ed25518"), "not an ed25519 host key"),
                             (HOST_KEY[:18] + b"\x20" + HOST_KEY[19:], "not an ed25519 host key")):
            with self.subTest(reason, size=len(data)):
                self.rejected(reason, "dropbear_ed25519_host_key", data)

    def test_refuses_the_mac_address(self):
        good = written(address(2))
        for data, reason in ((good.rstrip(b"\n"), "expected 13 to 18"), (written(address(2), "::"), "expected 13 to 18"),
                             (good.upper(), "lowercase hex"), (good[:-1] + b" \n", "lowercase hex"),
                             (good[:2] + b":" + good[2:], "lowercase hex"), (b"g" + good[1:], "lowercase hex"),
                             (good[:-1] + b"x", "lowercase hex"), (good[:-1] + b"\0\0\0\0\0\n", "holds a NUL or CR byte"),
                             (written(bytes(6)), "not the address of one station"),
                             (written(b"\xff" * 6), "not the address of one station"),
                             (written(address(3)), "not the address of one station"),
                             (written(address(0x0d), ":"), "not the address of one station")):
            with self.subTest(reason, size=len(data)):
                self.rejected(reason, "wlan-mac", data)


GOOD_NETWORKS = (b'ssid="n"\npsk="12345678"', b'ssid="' + b"n" * 32 + b'"\npsk="' + b"p" * 63 + b'"',
                 b"ssid=6e\npsk=" + b"0f" * 32, b"ssid=" + b"6e" * 32 + b"\nkey_mgmt=NONE\ndisabled=0\nmode=0",
                 b"ssid=6e\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=" + b"0f" * 32,
                 b'\tssid="n # m"\n\t#psk="12345678"\n\n\tpsk=' + b"0f" * 32,
                 b'ssid="n"\npsk="12345678"\nkey_mgmt=SAE\nieee80211w=2\nscan_ssid=1\npriority=10\npairwise=CCMP\ngroup=CCMP TKIP',
                 b'ssid="n"\nkey_mgmt=WPA-PSK SAE\npsk="12345678"')
BAD_NETWORKS = ((b'ssid="n"\npsk="1234567"', 3), (b'ssid="n"\npsk="' + b"p" * 64 + b'"', 3), (b'ssid="n"\npsk=' + b"0f" * 31, 3),
                (b'ssid="n"\npsk=12345678', 3), (b'ssid="n"', 1), (b'psk="12345678"', 1), (b'ssid=home net\npsk="12345678"', 2),
                (b'ssid="n\npsk="12345678"', 2), (b'ssid=""\npsk="12345678"', 2), (b'ssid=6e6\npsk="12345678"', 2),
                (b'ssid="' + b"n" * 33 + b'"\npsk="12345678"', 2), (b"ssid=" + b"6e" * 33 + b'\npsk="12345678"', 2),
                (b'ssid="n"\npsk="12345678"\ndisabled=2', 4), (b'ssid="n"\npsk="12345678"\nfoo=bar', 4),
                (b'ssid="n"\npsk="12345678" # home', 3), (b'ssid="n"\npsk="12345678"\npsk="87654321"', 4),
                (b'ssid="n"\npsk="12345678"\nkey_mgmt=NONE', 1), (b"ssid=6e\nkey_mgmt=SAE\npsk=" + b"0f" * 32, 1),
                (b'ssid="n"\nkey_mgmt=SAE\nsae_password="12345678"', 4), (b'ssid="n"\nkey_mgmt=WPA-EAP', 3))
FACTORY = ("system_b", "boot_b", "system_a", "boot_a", "cache", "uboot_b", "uboot_a")


def saved_list(unit="c" * 64, names=transfer.SAVED):
    return "".join([f"{hashlib.sha256(name.encode()).hexdigest()}  {name}.bin\n" for name in names] + [f"{unit}  unit\n"])


class FactoryListTest(Library):
    def listed(self, text, expected=None):
        path = self.work / "SHA256SUMS"
        path.write_text(text)
        return "factory_list", path, expected or hashlib.sha256(path.read_bytes()).hexdigest()

    def test_the_order_holds_every_saved_volume(self):
        self.assertEqual(sorted(FACTORY), sorted(transfer.SAVED))
        self.assertIn(f'\nFACTORY_SYSTEMS="{" ".join(FACTORY[:5])}"\n', SCRIPT)

    def test_a_sound_loader_is_replaced_last(self):
        for good, order, said in (("uboot_a uboot_b", "uboot_b uboot_a", 0), ("uboot_a", "uboot_b uboot_a", 0),
                                  ("uboot_b", "uboot_a uboot_b", 0), ("", "uboot_b uboot_a", 1)):
            with self.subTest(good):
                result = self.run_script('good=$1; sound() { case " $good " in *" $1 "*) ;; *) return 1 ;; esac; }; '
                                         'factory_loaders; echo "$order"', good)
                self.assertEqual((result.returncode, result.stderr), (0, ""))
                lines = result.stdout.splitlines()
                self.assertEqual((lines[-1], len(lines) - 1), (order, said))

    def test_reads_the_list_of_a_save(self):
        for name in FACTORY:
            result = self.run_script('factory_list "$1" "$2"; listed "$3[.]bin"', *self.listed(saved_list())[1:], name)
            self.assertEqual((result.returncode, result.stderr), (0, ""))
            self.assertEqual(result.stdout, hashlib.sha256(name.encode()).hexdigest() + "\n")

    def test_the_unit_line_is_the_one_of_transfer(self):
        unit = hashlib.sha256(b"a unit").hexdigest()
        labelled = hashlib.sha256(f"{transfer.UNIT_LABEL} {unit}".encode()).hexdigest()
        result = self.run_script('said=$1; unit_now() { echo "$said"; }; unit_line', unit)
        self.assertEqual((result.returncode, result.stdout), (0, hashlib.sha256(f"{labelled}\n".encode()).hexdigest() + "\n"))

    def test_refuses(self):
        whole = saved_list()
        lines = whole.splitlines(keepends=True)
        for text, reason in ((saved_list(names=("boot_a", "cache")), "not the list of a whole save"),
                             (whole + lines[0], "not the list of a whole save"),
                             ("".join(lines[:4] + lines[3:4] + lines[5:]), "no single line for system_b.bin"),
                             (whole.replace("cache.bin", "cache.img"), "no single line for cache.bin"),
                             (whole.replace("boot_a.bin", "boot_axbin"), "no single line for boot_a.bin"),
                             (whole.replace("  uboot_b.bin", " uboot_b.bin"), "no single line for uboot_b.bin"),
                             (whole.replace("  unit", "  misc"), "on which unit it was saved"),
                             ("#" * 5000, "does not have the expected SHA-256")):
            with self.subTest(reason):
                self.refused(reason, *self.listed(text))
        self.refused("does not have the expected SHA-256", *self.listed(whole, "0" * 64))
        self.refused("a SHA-256 has 64 digits", *self.listed(whole, "0"))
        self.refused("is not a regular file", "factory_list", self.work / "nothing", "0" * 64)


if __name__ == "__main__":
    unittest.main()

import base64
import contextlib
import importlib.util
import io
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location("bench", Path(__file__).with_name("bench-status.py"))
bench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bench)

PIN = b"opendot-bench ssh-ed25519 " + base64.b64encode(
    b"\0\0\0\x0bssh-ed25519\0\0\0\x20" + bytes(range(32))
) + b"\n"


def reply(slot=b"a", reason=b"normal", trial=0, fails=0, seq=7):
    return (b"6.12.120-echo64\n127.11 84.29\n" + slot + b"\0" + reason + b"\0"
            + struct.pack(">III", trial, fails, seq))


class Status(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.directory = Path(work.name)
        self.pin = self.directory / "known_hosts"
        self.pin.write_bytes(PIN)
        self.key = self.directory / "identity"
        self.key.touch()
        self.address = "192.0.2.17"
        self.args = [self.address, str(self.pin), str(self.key)]

    def test_one_fixed_read_only_request(self):
        saved = []

        def exchange(args, directory):
            saved.append(Path(directory))
            self.assertEqual((saved[-1] / "pin").read_bytes(), PIN)
            self.assertEqual(args[-2], "root@" + self.address)
            self.assertEqual(args[-1], "cd /sys/firmware/devicetree/base/chosen && uname -r && cat /proc/uptime opendot,slot opendot,boot-reason opendot,trial opendot,fail-count opendot,record-seq")
            return reply()

        output = io.StringIO()
        with patch.object(bench, "exchange", exchange), contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(self.args), 0)
        self.assertEqual(output.getvalue(), "kernel=6.12.120-echo64 uptime_s=127.11 slot=a reason=normal trial=0 failures=0 boot_seq=7\n")
        self.assertEqual(len(saved), 1)
        self.assertFalse(saved[0].exists())

    def test_openssh_configuration_without_connecting(self):
        args = bench.command(self.address, self.key)
        out = subprocess.check_output(["ssh", "-G", *args[1:]], text=True)
        for setting in ["hostkeyalias opendot-bench", "userknownhostsfile pin",
                        "globalknownhostsfile /dev/null", "hostkeyalgorithms ssh-ed25519",
                        "preferredauthentications publickey", "identityagent none",
                        "identitiesonly yes", "batchmode yes", "clearallforwardings yes"]:
            self.assertIn(setting, out.splitlines())
        self.assertRegex(out, r"(?m)^stricthostkeychecking (true|yes)$")
        self.assertRegex(out, r"(?m)^updatehostkeys (false|no)$")

    def test_openssh_finds_only_the_bench_alias(self):
        (self.directory / "pin").write_bytes(bench.pinned_key(self.pin))
        for alias, expected in [(bench.ALIAS, 0), ("echo1", 1)]:
            found = subprocess.run(["ssh-keygen", "-F", alias, "-f", "pin"],
                                   cwd=self.directory, capture_output=True)
            self.assertEqual(found.returncode, expected)
            self.assertEqual(PIN in found.stdout, expected == 0)

    def test_wrong_alias_multiple_keys_and_bad_blobs_never_connect(self):
        for bad in [b"", PIN.replace(b"opendot-bench", b"echo1"),
                    PIN.replace(b"opendot-bench", b"*"), PIN + PIN, PIN[:-2],
                    PIN.replace(b"AAAA", b"BBBB"), PIN + b" " * 300]:
            self.pin.write_bytes(bad)
            with self.assertRaises(ValueError):
                bench.pinned_key(self.pin)

    def test_accepts_one_address_and_no_command(self):
        with patch.object(bench, "exchange") as call, contextlib.redirect_stderr(io.StringIO()):
            for bad in ["echo1", "-V", "a@b", "127.0.0.1", "::1", "0.0.0.0",
                        "224.0.0.1", self.address + "\n" + self.address]:
                self.assertEqual(bench.main([bad, *self.args[1:]]), 2)
            self.assertEqual(bench.main([*self.args, "true"]), 2)
            call.assert_not_called()

    def test_handoff(self):
        for reason in bench.REASONS:
            trial = int(reason in ("trial", "key"))
            seq = 0 if reason == "no-record" else 0x01020304
            info = bench.report(reply(b"b", reason.encode(), trial, 15, seq))
            self.assertIn(f"slot=b reason={reason} trial={trial} failures=15 boot_seq={seq}", info)

    def test_bad_reply(self):
        for bad in [reply(b"x"), reply(reason=b"other"), reply(trial=1), reply(fails=16),
                    reply(reason=b"no-record"), reply(reason=b"trial"), reply()[:-1],
                    reply() + b"x", b"banner\n" + reply(), reply().replace(b"127", b"x"),
                    reply().replace(b"echo64", b"other")]:
            with self.assertRaises(ValueError):
                bench.report(bad)

    def test_audio_ubi_checks(self):
        attrs = {"ubi0/mtd_num": "7", "ubi0/ro_mode": "1",
                 "ubi0_7/name": "boot_a", "ubi0_8/name": "boot_b"}
        for volume in ("ubi0_7", "ubi0_8"):
            for flag in ("corrupted", "upd_marker"):
                attrs[f"{volume}/{flag}"] = "0"
        for path, value in attrs.items():
            dest = self.directory / path
            dest.parent.mkdir(exist_ok=True)
            dest.write_text(value + "\n")

        def run(change=""):
            script = bench.AUDIO_REQUEST.replace("/sys/class/ubi/ubi0", "./ubi0")
            script = script.replace(bench.REQUEST, "printf handoff")
            stub = ('busybox() { printf "%s " "$*"; ' + change + ' }\n')
            return subprocess.run(["sh", "-c", stub + script], cwd=self.directory,
                                  capture_output=True, timeout=5)

        good = run()
        self.assertEqual(good.returncode, 0)
        self.assertEqual(good.stdout, b"handoffhead -c 5697536 /dev/ubi0_7 head -c 5697536 /dev/ubi0_8 ")
        for path, value in attrs.items():
            dest = self.directory / path
            dest.write_text("0\n" if value != "0" else "1\n")
            refused = run()
            self.assertNotEqual(refused.returncode, 0, path)
            self.assertEqual(refused.stdout, b"")
            dest.write_text(value + "\n")
        self.assertNotEqual(run("return 1;").returncode, 0)
        late = run("echo 1 > ubi0_8/upd_marker;")
        self.assertNotEqual(late.returncode, 0)
        self.assertEqual(late.stdout, good.stdout)

    def test_transport_limits(self):
        def run(script, timeout=3):
            return bench.exchange([sys.executable, "-I", "-B", "-c", script], self.directory, timeout)

        self.assertEqual(run("print('ok')"), b"ok\n")
        with self.assertRaises(OSError):
            run("print('ok'); raise SystemExit(255)")
        with self.assertRaises(ValueError):
            run("print('x' * 257)")
        with self.assertRaises(TimeoutError):
            run("import time; time.sleep(10)", 0.1)

    def test_no_private_output_on_failure(self):
        output = io.StringIO()
        with patch.object(bench, "exchange", side_effect=OSError(str(self.key))), \
                contextlib.redirect_stderr(output), contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(self.args), 1)
        self.assertNotIn(str(self.directory), output.getvalue())
        self.assertNotIn(self.address, output.getvalue())


if __name__ == "__main__":
    unittest.main()

import base64
import contextlib
import hashlib
import importlib.util
import io
import shutil
import socket
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib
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


def fit(magic=b"\xd0\x0d\xfe\xed", total=bench.FIT_SIZE):
    body = bytearray(bench.FIT_SIZE)
    body[0:4] = magic
    body[4:8] = total.to_bytes(4, "big")
    return bytes(body)


def record(seq=7, active=0, flags=7, max_fail=3, commit_time=0,
           build=(b"\0" * 8, b"\0" * 8), magic=0x5242444f, version=1, length=64):
    body = struct.pack("<IHHIBBBxQ8s8s20x", magic, version, length, seq,
                       active, flags, max_fail, commit_time, build[0], build[1])
    return body + struct.pack("<I", zlib.crc32(body))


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

    def test_audio_preflight_one_request_and_full_report(self):
        good = fit()
        saved = []

        def exchange(args, directory, timeout=12, limit=256):
            saved.append((args[-1], Path(directory)))
            self.assertEqual((saved[-1][1] / "pin").read_bytes(), PIN)
            self.assertEqual(args[-2], "root@" + self.address)
            return reply() + good + good

        output = io.StringIO()
        with patch.object(bench, "FIT_SHA256", hashlib.sha256(good).hexdigest()), \
                patch.object(bench, "exchange", exchange), contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(["--audio-preflight", *self.args]), 0)
        self.assertEqual([command for command, _ in saved], [bench.AUDIO_REQUEST])
        self.assertEqual(
            output.getvalue(),
            "kernel=6.12.120-echo64 uptime_s=127.11 slot=a reason=normal trial=0 "
            "failures=0 boot_seq=7 boot_a=match boot_b=match\n",
        )
        self.assertFalse(saved[0][1].exists())

    def test_audio_preflight_bad_header_even_with_matching_digest(self):
        for blob in [fit(magic=b"\x00\x0d\xfe\xed"), fit(total=bench.FIT_SIZE + 1),
                     fit(total=bench.FIT_SIZE - 1)]:
            with patch.object(bench, "FIT_SHA256", hashlib.sha256(blob).hexdigest()), \
                    patch.object(bench, "exchange", return_value=reply() + blob + blob), \
                    contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(bench.main(["--audio-preflight", *self.args]), 1)

    def test_audio_preflight_corruption_on_each_side(self):
        good = fit()
        damaged = bytearray(good)
        damaged[64] ^= 1
        damaged = bytes(damaged)
        for data in [reply() + damaged + good, reply() + good + damaged]:
            with patch.object(bench, "FIT_SHA256", hashlib.sha256(good).hexdigest()), \
                    patch.object(bench, "exchange", return_value=data), \
                    contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(bench.main(["--audio-preflight", *self.args]), 1)

    def test_audio_preflight_short_or_trailing_bytes(self):
        good = fit()
        full = reply() + good + good
        for data in [full[:-1], full + b"\0"]:
            with patch.object(bench, "FIT_SHA256", hashlib.sha256(good).hexdigest()), \
                    patch.object(bench, "exchange", return_value=data), \
                    contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(bench.main(["--audio-preflight", *self.args]), 1)

    def test_audio_preflight_bad_handoff(self):
        good = fit()
        for handoff in [reply(b"b"), reply(seq=1), reply(reason=b"manual"),
                        reply(fails=1), reply(reason=b"trial", trial=1),
                        reply().replace(b"6.12.120", b"6.12.119")]:
            with patch.object(bench, "FIT_SHA256", hashlib.sha256(good).hexdigest()), \
                    patch.object(bench, "exchange", return_value=handoff + good + good), \
                    contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(bench.main(["--audio-preflight", *self.args]), 1)

    def test_audio_preflight_no_private_output_on_failure(self):
        output = io.StringIO()
        with patch.object(bench, "exchange", side_effect=OSError(str(self.key))), \
                contextlib.redirect_stderr(output), contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(["--audio-preflight", *self.args]), 1)
        self.assertNotIn(str(self.directory), output.getvalue())
        self.assertNotIn(self.address, output.getvalue())

    def test_audio_preflight_rejects_extra_arguments(self):
        with patch.object(bench, "exchange") as call, contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(bench.main(["--audio-preflight", *self.args, "true"]), 2)
            call.assert_not_called()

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

    def test_bench_name_is_resolved_once_and_pinned(self):
        for network in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"):
            address = str(bench.ipaddress.IPv4Network(network)[17])
            row = (socket.AF_INET, socket.SOCK_STREAM, 6, "", (address, 0))
            for mode in bench.REQUESTS:
                with patch.object(socket, "getaddrinfo", return_value=[row, row]) as lookup:
                    args = bench.command("opendot", self.key, mode=mode)
                    lookup.assert_called_once_with("opendot", None, socket.AF_INET, socket.SOCK_STREAM)
                    self.assertEqual(args, bench.command(address, self.key, mode=mode))
                    self.assertIn("HostKeyAlias=opendot-bench", args)
                    self.assertIn("StrictHostKeyChecking=yes", args)

    def test_ambiguous_or_nonlocal_name_never_connects(self):
        local = str(bench.ipaddress.IPv4Network("10.0.0.0/8")[17])
        other = str(bench.ipaddress.IPv4Network("10.0.0.0/8")[18])
        with patch.object(bench, "exchange") as call, contextlib.redirect_stderr(io.StringIO()):
            for addresses in [[], [local, other], [local, self.address], [self.address],
                              ["127.0.0.1"], ["224.0.0.1"], ["0.0.0.0"]]:
                rows = [(socket.AF_INET, socket.SOCK_STREAM, 6, "", (a, 0)) for a in addresses]
                with patch.object(socket, "getaddrinfo", return_value=rows):
                    self.assertEqual(bench.main(["opendot", *self.args[1:]]), 2)
            with patch.object(socket, "getaddrinfo", side_effect=socket.gaierror):
                self.assertEqual(bench.main(["opendot", *self.args[1:]]), 2)
            with patch.object(socket, "getaddrinfo") as lookup:
                for name in ("echo1", "opendot.local", "opendot.", "opendot\n"):
                    self.assertEqual(bench.main([name, *self.args[1:]]), 2)
                lookup.assert_not_called()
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

    def test_recovery_fixed_reply(self):
        expected = b"recovery_baseline=pass\n"
        for data in (expected, b"", expected[:-1], expected * 2, b"private\n" + expected):
            output = io.StringIO()
            with patch.object(bench, "exchange", return_value=data) as call, \
                    contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                self.assertEqual(bench.main(["--recovery-baseline", *self.args]), int(data != expected))
            call.assert_called_once()
            self.assertEqual(call.call_args.args[0][-1], bench.RECOVERY_REQUEST)
            self.assertEqual(call.call_args.kwargs, {"limit": len(expected)})
            self.assertEqual(output.getvalue(), expected.decode() if data == expected else
                             "Could not verify the bench SSH session and boot report.\n")

    @unittest.skipUnless(shutil.which("busybox"), "BusyBox required for recovery fixtures")
    def test_recovery_busybox(self):
        root = self.directory
        chosen = "sys/firmware/devicetree/base/chosen/opendot,"
        ubi = "sys/class/ubi/ubi0"
        boot = "proc/sys/kernel/random/boot_id"
        line = (b"[    2.123456] opendot-stage1: copied /mnt/data/techo5-linux/dropbear/"
                b"dropbear_ed25519_host_key\n")
        files = {
            "release": b"6.12.120-echo64\n", "messages": b"other\n" + line,
            boot: b"01234567-89ab-4cde-8012-3456789abcde\n",
            "proc/uptime": b"600.01 10.00\n", chosen + "slot": b"a\0",
            chosen + "boot-reason": b"normal\0", chosen + "trial": bytes(4),
            chosen + "fail-count": bytes(4), chosen + "record-seq": bytes.fromhex("00000007"),
            ubi + "/mtd_num": b"7\n", ubi + "/ro_mode": b"1\n",
            "sys/class/mtd/mtd7/ecc_failures": b"0\n",
        }
        names = ("uboot_a uboot_b tee1 tee2 idme_nand persist misc boot_a boot_b "
                 "system_a system_b cache userdata mcupm_a mcupm_b scp_a scp_b")
        for i, name in enumerate(names.split()):
            files[f"{ubi}_{i}/name"] = name.encode() + b"\n"
            for flag in ("corrupted", "upd_marker"):
                files[f"{ubi}_{i}/{flag}"] = b"0\n"
        for path, data in files.items():
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_bytes(data)

        def run(action="true", success=False):
            script = bench.RECOVERY_REQUEST.replace("uname -r", 'cat "$root/release"')
            for prefix in ("/sys/class/", "/sys/firmware/", "/proc/"):
                script = script.replace(prefix, '"$root"' + prefix)
            script = script.replace("busybox dmesg", '(cat "$root/messages"; ' + action + ')')
            self.assertNotIn("dmesg", script)
            self.assertNotIn("/dev/ubi", script)
            result = subprocess.run(["busybox", "ash", "-c", "root=$PWD\n" + script],
                                    cwd=root, capture_output=True, timeout=5)
            self.assertEqual(result.returncode == 0, success)
            self.assertEqual(result.stdout, b"recovery_baseline=pass\n" if success else b"")
            self.assertEqual(result.stderr, b"")

        run(success=True)
        for path, data in files.items():
            with self.subTest(path=path):
                (root / path).write_bytes(b"1\n" if data == b"0\n" else b"invalid\n")
                run()
                (root / path).write_bytes(data)
        for path, values in {
            "proc/uptime": [b"600.00 1.00\n", b"599.99 1.00\n", b"601.00 0.00\n" * 2],
            boot: [files[boot] * 2, b"0" * 36 + b"\n"],
            chosen + "slot": [b"b\0", b"a"], chosen + "boot-reason": [b"manual\0"],
            chosen + "record-seq": [bytes.fromhex("00000008")],
            "messages": [b"", line * 2, line[15:], b"x" + line, line.replace(b".", b"x"),
                         line.replace(b"123456", b"12345"), line.rstrip() + b".bak\n",
                         line + line.replace(b"copied", b"failed"), line.replace(b"linux", b"other")],
        }.items():
            for value in values:
                with self.subTest(path=path, value=value):
                    (root / path).write_bytes(value)
                    run()
                    (root / path).write_bytes(files[path])
        extra = root / (ubi + "_17")
        extra.mkdir()
        run()
        extra.rmdir()
        run("exit 1")
        run('echo 1 > "$root/sys/class/ubi/ubi0_12/upd_marker"')
        (root / (ubi + "_12/upd_marker")).write_bytes(b"0\n")
        run('echo 11234567-89ab-4cde-8012-3456789abcde > "$root/proc/sys/kernel/random/boot_id"')
        (root / boot).unlink()
        run()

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

    def test_button_interrupts(self):
        rows = (b" CPU0 CPU1 CPU2 CPU3\n"
                b" 56: 1 0 0 2 mt-eint 41 Edge action\n"
                b"154: 0 1 2 3 cpld 1 Edge volumeup\n"
                b"155: 0 0 0 0 cpld 0 Edge volumedown\n"
                b"156: 0 0 1 0 cpld 3 Edge mute\n"
                b"157: 1 1 0 0 cpld 4 Edge mute_state\n")
        output = io.StringIO()
        with patch.object(bench, "exchange", return_value=rows + reply()) as call, \
                contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(["--button-irqs", *self.args]), 0)
        call.assert_called_once()
        self.assertEqual(call.call_args.args[0][-1], bench.BUTTON_REQUEST)
        self.assertEqual(output.getvalue(), bench.report(reply()) + " volumeup_irqs=6 "
                         "volumedown_irqs=0 action_irqs=3 mute_irqs=1 mute_state_irqs=2\n")
        for old, new in [(b"CPU1", b"CPU0"), (b"CPU1", b"CPU4"), (b"0 1 2 3", b"1 2 3"),
                         (b"0 1 2 3", b"0 -1 2 3"), (b"mt-eint", b"cpld"),
                         (b"41 Edge", b"42 Edge"), (b"Edge", b"Level"),
                         (b"mute_state", b"mute"), (b"155:", b"154:")]:
            with self.subTest(old=old), self.assertRaises(ValueError):
                bench.button_report(rows.replace(old, new) + reply())
        for data in [rows + reply()[:-1], rows.split(b"157:")[0] + reply(), rows + rows + reply()]:
            with self.assertRaises(ValueError):
                bench.button_report(data)

        path = self.directory / "interrupts"
        path.write_bytes(rows + b"158: 1 0 0 0 cpld 2 Edge unrelated\n")
        script = bench.BUTTON_REQUEST.replace("/proc/interrupts", "./interrupts")
        script = script.replace(bench.REQUEST, "printf handoff")
        self.assertEqual(subprocess.check_output(["sh", "-c", script], cwd=self.directory),
                         rows + b"handoff")

    def test_record_request_uses_only_two_record_prefixes(self):
        attrs = {"ubi0/mtd_num": "7", "ubi0/ro_mode": "1", "ubi0_11/name": "cache",
                 "ubi0_11/type": "dynamic", "ubi0_11/reserved_ebs": "20",
                 "ubi0_11/usable_eb_size": "258048", "ubi0_11/upd_marker": "0",
                 "ubi0_11/corrupted": "0"}
        for path, value in attrs.items():
            dest = self.directory / path
            dest.parent.mkdir(exist_ok=True)
            dest.write_text(value + "\n")
        cache = self.directory / "cache"
        cache.write_bytes(b"a" * 64 + b"x" * (258048 - 64) + b"b" * 64 + b"x" * 64)
        script = bench.RECORD_REQUEST.replace("/sys/class/ubi/ubi0", "./ubi0")
        script = script.replace("/dev/ubi0_11", "./cache").replace("[ -c ", "[ -f ")
        script = script.replace(bench.REQUEST, "printf handoff")

        def run(after=""):
            stub = 'busybox() { "$@" || exit 1; ' + after + ' }\n'
            return subprocess.run(["sh", "-c", stub + script], cwd=self.directory,
                                  capture_output=True, timeout=5)

        good = run()
        self.assertEqual(good.returncode, 0)
        self.assertEqual(good.stdout, b"handoff" + b"a" * 64 + b"b" * 64)
        for path, value in attrs.items():
            dest = self.directory / path
            dest.write_text("invalid\n")
            refused = run()
            self.assertNotEqual(refused.returncode, 0, path)
            self.assertEqual(refused.stdout, b"")
            dest.write_text(value + "\n")
        self.assertNotEqual(run("echo 1 > ubi0_11/upd_marker;").returncode, 0)
        cache.rename(self.directory / "other")
        cache.symlink_to("other")
        self.assertNotEqual(run().returncode, 0)

    def test_attach_accepts_read_only_or_the_guard_of_the_running_slot(self):
        (self.directory / "ubi0").mkdir()
        script = "set -eu\nubi=./ubi0\n" + bench.ATTACHED + "\nattached\necho ok"
        script = script.replace("/sys/class/ubi/opendot_guard", "./guard")
        script = script.replace("/sys/firmware/devicetree/base/chosen/opendot,slot", "./slot")

        def run(mode, slot=None, guard=None, mtd="7"):
            for name, value in [("ubi0/mtd_num", mtd + "\n"), ("ubi0/ro_mode", mode + "\n"),
                                ("slot", slot), ("guard", guard)]:
                path = self.directory / name
                path.unlink(missing_ok=True)
                if value is not None:
                    path.write_text(value)
            result = subprocess.run(["sh", "-c", 'busybox() { "$@"; }\n' + script],
                                    cwd=self.directory, capture_output=True, timeout=5)
            return result.returncode == 0 and result.stdout == b"ok\n"

        self.assertTrue(run("1"))
        self.assertFalse(run("1", mtd="6"))
        self.assertFalse(run("0"))
        self.assertFalse(run("2", "a\0", "cache\n"))
        self.assertFalse(run("0", "a\0"))
        self.assertFalse(run("0", None, "cache\n"))
        for slot, other in (("a", "b"), ("b", "a")):
            self.assertTrue(run("0", slot + "\0", "cache\n"))
            self.assertTrue(run("0", slot + "\0", f"cache boot_{other} system_{other}\n"))
            self.assertTrue(run("0", slot + "\0", f"cache boot_{other} system_{other} userdata\n"))
            for guard in ("", "\n", f"cache boot_{slot} system_{slot}\n", f"cache boot_{other}\n",
                          f"boot_{other} system_{other}\n", "cache userdata\n",
                          f"cache boot_{slot} system_{slot} userdata\n",
                          f"cache boot_{other} userdata\n",
                          f"boot_{other} system_{other} userdata\n",
                          f"cache boot_{other} system_{other} tee1\n",
                          f"cache boot_{other} system_{other} userdata tee1\n",
                          f"cache boot_{other} system_{other} userdata userdata\n",
                          f"cache boot_{other} system_{other}  userdata\n",
                          f"cache boot_{other} system_{other} userdata2\n",
                          f"cache boot_{other} userdata system_{other}\n",
                          f"cache boot_{other} system_{other} userdata \n", "userdata\n"):
                self.assertFalse(run("0", slot + "\0", guard), guard)
        self.assertFalse(run("0", "c\0", "cache\n"))

    def test_records_one_request_and_full_report(self):
        for flags, max_fail, suffix in [
            (7, 3, " records=match bootable_a=1 bootable_b=1 fallback=1 max_fail=3"),
            (1, 1, " records=match bootable_a=1 bootable_b=0 fallback=0 max_fail=1"),
        ]:
            blob = record(flags=flags, max_fail=max_fail)
            saved = []

            def exchange(args, directory, timeout=12, limit=256):
                saved.append((args[-1], Path(directory)))
                self.assertEqual((saved[-1][1] / "pin").read_bytes(), PIN)
                self.assertEqual(args[-2], "root@" + self.address)
                return reply() + blob + blob

            output = io.StringIO()
            with patch.object(bench, "exchange", exchange), contextlib.redirect_stdout(output):
                self.assertEqual(bench.main(["--records", *self.args]), 0)
            self.assertEqual([command for command, _ in saved], [bench.RECORD_REQUEST])
            self.assertEqual(
                output.getvalue(),
                "kernel=6.12.120-echo64 uptime_s=127.11 slot=a reason=normal trial=0 "
                "failures=0 boot_seq=7" + suffix + "\n",
            )
            self.assertFalse(saved[0][1].exists())

    def test_records_refuses_mismatch_crc_fields_and_shape(self):
        good = record()
        full = reply() + good + good
        bad_crc = good[:-1] + bytes([good[-1] ^ 1])
        for data in [
            reply() + good + record(max_fail=5),
            reply() + good + record(commit_time=1),
            reply() + good + record(build=(b"x" * 8, b"y" * 8)),
            reply() + bad_crc * 2,
            reply() + record(magic=0x4f424452) * 2,
            reply() + record(version=2) * 2,
            reply() + record(length=63) * 2,
            full[:-1],
            full + b"\0",
        ]:
            with self.subTest(data=data), patch.object(bench, "exchange", return_value=data), \
                    contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(bench.main(["--records", *self.args]), 1)

    def test_records_refuses_unbootable_unknown_flags_and_handoff_skew(self):
        for blob in [record(flags=2), record(flags=0x0f), record(seq=8),
                     record(active=1, flags=2), record(active=2),
                     record(max_fail=0), record(max_fail=8)]:
            with self.subTest(blob=blob), self.assertRaises(ValueError):
                bench.record_report(reply() + blob * 2)
        for seq in (0, 0xffffffff):
            with self.assertRaises(ValueError):
                bench.record_report(reply(seq=seq) + record(seq=seq) * 2)
        for reason in (b"trial", b"key", b"fallback", b"trial-failed"):
            with self.assertRaises(ValueError):
                bench.record_report(reply(reason=reason, trial=int(reason in (b"trial", b"key")))
                                    + record() * 2)

    def test_records_accepts_committed_b_at_upper_bounds(self):
        blob = record(active=1, flags=2, max_fail=7, seq=0xfffffffe)
        result = bench.record_report(reply(slot=b"b", seq=0xfffffffe) + blob * 2)
        self.assertIn("slot=b reason=normal", result)
        self.assertTrue(result.endswith("records=match bootable_a=0 bootable_b=1 fallback=0 max_fail=7"))

    def test_records_no_private_output_on_failure(self):
        output = io.StringIO()
        with patch.object(bench, "exchange", side_effect=OSError(str(self.key))), \
                contextlib.redirect_stderr(output), contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(["--records", *self.args]), 1)
        self.assertNotIn(str(self.directory), output.getvalue())
        self.assertNotIn(self.address, output.getvalue())

    def test_bootloaders_match_both_full_volume_readbacks(self):
        line = b"0386851fb455cfcaedf6e580db93981c9fe095ceb0c0fd818071e7fb5e675cd9  -\n"
        output = io.StringIO()
        with patch.object(bench, "exchange", return_value=reply() + line * 2) as call, \
                contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(["--bootloaders", *self.args]), 0)
        call.assert_called_once()
        self.assertEqual(call.call_args.args[0][-1], bench.UBOOT_REQUEST)
        self.assertEqual(call.call_args.kwargs, {"timeout": 120, "limit": 392})
        self.assertEqual(output.getvalue(), bench.report(reply()) + " uboot_a=match uboot_b=match\n")

    def test_bootloaders_refuse_wrong_volume_or_boot(self):
        line = bench.UBOOT.encode() + b"  -\n"
        wrong = bench.SYSTEM_A.encode() + b"  -\n"
        for data in (reply() + wrong + line, reply() + line + wrong, reply() + wrong * 2,
                     reply() + line, reply() + line * 3, reply() + line * 2 + b" ",
                     reply(seq=8) + line * 2, reply(b"b") + line * 2, reply(fails=1) + line * 2):
            with self.subTest(data=data), patch.object(bench, "exchange", return_value=data), \
                    contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(bench.main(["--bootloaders", *self.args]), 1)

    def test_systems_one_request_and_full_report(self):
        saved = []

        def exchange(args, directory, timeout=12, limit=256):
            saved.append((args[-1], Path(directory)))
            self.assertEqual((saved[-1][1] / "pin").read_bytes(), PIN)
            self.assertEqual(args[-2], "root@" + self.address)
            return reply() + bench.SYSTEM_A.encode() + b"  -\n" + bench.SYSTEM_B.encode() + b"  -\n"

        output = io.StringIO()
        with patch.object(bench, "exchange", exchange), contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(["--systems", *self.args]), 0)
        self.assertEqual([command for command, _ in saved], [bench.SYSTEM_REQUEST])
        self.assertEqual(
            output.getvalue(),
            "kernel=6.12.120-echo64 uptime_s=127.11 slot=a reason=normal trial=0 "
            "failures=0 boot_seq=7 system_a=match system_b=match\n",
        )
        self.assertFalse(saved[0][1].exists())

    def test_systems_digests_are_distinct_lowercase_sha256(self):
        for digest in (bench.SYSTEM_A, bench.SYSTEM_B):
            self.assertRegex(digest, r"\A[0-9a-f]{64}\Z")
        self.assertNotEqual(bench.SYSTEM_A, bench.SYSTEM_B)

    def test_systems_refuses_bad_digests_shape_and_handoff(self):
        a = bench.SYSTEM_A.encode()
        b = bench.SYSTEM_B.encode()

        def line(digest):
            return digest + b"  -\n"

        def wrong(digest):
            return digest[:-1] + (b"0" if digest[-1:] != b"0" else b"1")

        good = reply() + line(a) + line(b)
        for data in [
            reply() + line(b) + line(a),
            reply() + line(a) + line(a),
            reply() + line(b) + line(b),
            reply() + line(wrong(a)) + line(b),
            reply() + line(a) + line(wrong(b)),
            reply() + line(a[:-1]) + line(b),
            reply() + line(a + b"0") + line(b),
            reply() + a + b" -\n" + line(b),
            reply() + a + b"  \n" + line(b),
            good + b"\0",
            good + line(a),
            good[:-1],
            reply(b"b") + line(a) + line(b),
            reply(seq=1) + line(a) + line(b),
            reply().replace(b"6.12.120", b"6.12.119") + line(a) + line(b),
        ]:
            with self.subTest(data=data), patch.object(bench, "exchange", return_value=data), \
                    contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(bench.main(["--systems", *self.args]), 1)

    def test_systems_rejects_extra_arguments(self):
        with patch.object(bench, "exchange") as call, contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(bench.main(["--systems", *self.args, "true"]), 2)
            call.assert_not_called()

    def test_no_private_output_on_failure(self):
        output = io.StringIO()
        with patch.object(bench, "exchange", side_effect=OSError(str(self.key))), \
                contextlib.redirect_stderr(output), contextlib.redirect_stdout(output):
            self.assertEqual(bench.main(self.args), 1)
        self.assertNotIn(str(self.directory), output.getvalue())
        self.assertNotIn(self.address, output.getvalue())


if __name__ == "__main__":
    unittest.main()

import contextlib
import importlib.util
import io
import os
import pathlib
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("mute_log_check", pathlib.Path(__file__).with_name("mute-log-check.py"))
mute_log_check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mute_log_check)

HEADER = "input=/dev/input/event0 polarity=unverified source=events-once state=kernel-cache"
FOOTER = "opens=1 failures=0"
START = "bench-supervise: child 4242 of supervisor 4240, lifetime {} s, then TERM, KILL after 5 s"
END = "bench-supervise: child 4242 reaped: exit status: 0"
BASELINE = "[ 1.0] watchdog enabled private\n"
READY = BASELINE + "[ 2.0] ready private\n"
DEADLINES = {"quiet": 20, "presses": 50}


def sample(n, raw, status=None, readings="[Unknown]", name="gpio-keys"):
    if status is None:
        status = "verifying" if n == 0 else "polarity-unverified"
    return f"sample={n} readings={readings} raw={raw} status={status} name={name}"


def make(count, start=0, flips=None):
    flips = flips or {}
    lines = [HEADER]
    level = start
    for n in range(count):
        for raw in flips.get(n, []):
            lines.append(f"edge sample={n} raw={raw} age_us={1200 + n}")
            level = raw
        lines.append(sample(n, level))
    lines.append(FOOTER)
    return lines


def quiet(raw=0):
    return make(50, raw)


def presses(start=0, first=10, second=20, count=300):
    return make(count, start, {first: [1 - start], second: [start]})


def text(lines):
    return "\n".join(lines) + "\n"


def errors_of(mode, lines, exit_code=0, stderr=None, raw=False):
    return mute_log_check.check(mode, lines if raw else text(lines), exit_code, stderr)[0]


class Accepts(unittest.TestCase):
    def test_quiet_either_level(self):
        for raw in (0, 1):
            self.assertEqual(errors_of("quiet", quiet(raw)), [])

    def test_presses_either_direction(self):
        for start in (0, 1):
            self.assertEqual(errors_of("presses", presses(start)), [])

    def test_presses_at_the_limits(self):
        self.assertEqual(errors_of("presses", presses(0, 5, 6)), [])
        self.assertEqual(errors_of("presses", presses(1, 5, 296)), [])

    def test_summary_names_no_polarity(self):
        summary = mute_log_check.check("presses", text(presses()), 0)[1]
        self.assertNotIn("muted", summary)
        self.assertIn("raw 0 to 1 in sample 10", summary)

    def test_supervisor_stderr(self):
        for mode, seconds in (("quiet", 20), ("presses", 50)):
            lines = quiet() if mode == "quiet" else presses()
            self.assertEqual(errors_of(mode, lines, stderr=START.format(seconds) + "\n" + END + "\n"), [])


class Fails(unittest.TestCase):
    def fails(self, mode, lines, needle, **kw):
        errors = errors_of(mode, lines, **kw)
        self.assertTrue(errors, f"accepted: {needle}")
        self.assertTrue(any(needle in error for error in errors), f"{needle!r} not in {errors}")

    def test_exit_status(self):
        for code in (1, 2, 3, 4, 124, 125, 143):
            self.fails("quiet", quiet(), f"exit status {code}", exit_code=code)

    def test_all_reads_failed_with_exit_zero(self):
        lines = [HEADER]
        for n in range(50):
            lines.append(f"sample={n} readings=[Unknown] raw=none status=open-failed:PermissionDenied name=none")
        lines.append("opens=0 failures=50")
        errors = errors_of("quiet", lines)
        self.assertTrue(errors)
        self.assertTrue(any("opens=1 failures=0" in e for e in errors))
        self.assertTrue(any("raw none with status open-failed:PermissionDenied" in e for e in errors))

    def test_header(self):
        for bad in (
            HEADER.replace("unverified", "set-is-muted"),
            HEADER.replace("unverified", "set-is-unmuted"),
            HEADER.replace("events-once", "events"),
            HEADER.replace("events-once", "poll"),
            HEADER.replace("events-once", "direct"),
            HEADER.replace("event0", "event1"),
            HEADER.replace("kernel-cache", "cpld-register"),
            HEADER + " ",
            "",
        ):
            lines = quiet()
            lines[0] = bad
            self.fails("quiet", lines, "the first line")

    def test_header_missing(self):
        self.fails("quiet", quiet()[1:], "the first line")

    def test_footer(self):
        for bad in ("opens=2 failures=0", "opens=1 failures=1", "opens=0 failures=0", "opens=1 failures=0 ", "failures=0 opens=1"):
            lines = quiet()
            lines[-1] = bad
            self.fails("quiet", lines, "is missing")
        self.fails("quiet", quiet()[:-1], "is missing")

    def test_text_after_the_footer(self):
        self.fails("quiet", quiet() + ["sample=50 readings=[Unknown] raw=0 status=polarity-unverified name=gpio-keys"], "after the final line")
        self.fails("quiet", quiet() + [FOOTER], "after the final line")

    def test_sample_count(self):
        self.fails("quiet", make(49), "49 samples")
        self.fails("quiet", make(51), "51 samples")
        self.fails("presses", presses(count=299), "299 samples")
        self.fails("presses", presses(count=301), "301 samples")
        self.fails("presses", quiet(), "50 samples")
        self.fails("quiet", presses(), "300 samples")

    def test_sample_numbers(self):
        lines = quiet()
        lines[10] = lines[10].replace("sample=9 ", "sample=10 ")
        self.fails("quiet", lines, "expected 9")
        lines = quiet()
        lines[10], lines[11] = lines[11], lines[10]
        self.fails("quiet", lines, "expected")
        lines = quiet()
        lines[11] = lines[10]
        self.fails("quiet", lines, "expected 10")
        lines = quiet()
        lines[3] = lines[3].replace("sample=2 ", "sample=02 ")
        self.fails("quiet", lines, "not a line")

    def test_every_status_but_the_expected_one(self):
        bad = (
            "ok",
            "changed",
            "events-lost",
            "event-flood",
            "bad-sequence",
            "bad-timestamp",
            "state-mismatch",
            "partial-read",
            "identity-changed",
            "verifying",
            "open-failed:PermissionDenied",
            "read-failed:Other",
            "query-failed:Other",
            "",
        )
        for status in bad:
            lines = quiet()
            lines[20] = lines[20].replace("status=polarity-unverified", f"status={status}")
            self.fails("quiet", lines, "line 21")

    def test_first_sample_status(self):
        lines = quiet()
        lines[1] = sample(0, 0, "polarity-unverified")
        self.fails("quiet", lines, "expected verifying")
        lines = quiet()
        lines[1] = sample(0, 0, "events-lost")
        self.fails("quiet", lines, "expected verifying")

    def test_readings(self):
        for bad in ("[Muted]", "[Unmuted]", "[]", "[Unknown, Unknown]", "[Unknown, Muted]", "[Muted, Unknown]"):
            lines = quiet()
            lines[5] = sample(4, 0, readings=bad)
            self.fails("quiet", lines, "readings")

    def test_name(self):
        for bad in ("none", "gpio-keys-2", "gpio-keys ", "GPIO-KEYS", ""):
            lines = quiet()
            lines[5] = sample(4, 0, name=bad)
            self.fails("quiet", lines, "name")

    def test_raw_values(self):
        for bad in ("none", "2", "-1", "01"):
            lines = quiet()
            lines[5] = sample(4, 0).replace("raw=0", f"raw={bad}")
            self.fails("quiet", lines, "expected 0 or 1")
        lines = quiet()
        lines[5] = sample(4, 0).replace("raw=0", "raw=")
        self.fails("quiet", lines, "not a line")

    def test_quiet_with_an_edge(self):
        lines = make(50, 0, {20: [1]})
        self.fails("quiet", lines, "1 edges")

    def test_quiet_with_a_pulse_in_one_sample(self):
        lines = make(50, 0, {20: [1, 0]})
        self.fails("quiet", lines, "2 edges")

    def test_quiet_raw_changes_without_an_edge(self):
        lines = quiet()
        lines[30] = sample(29, 1)
        self.fails("quiet", lines, "the raw value changes")
        self.fails("quiet", lines, "edges leave the level")

    def test_quiet_first_sample_differs(self):
        lines = quiet()
        lines[1] = sample(0, 1)
        self.fails("quiet", lines, "the raw value changes")

    def test_no_presses(self):
        self.fails("presses", make(300), "0 edges")

    def test_one_press(self):
        self.fails("presses", make(300, 0, {10: [1]}), "1 edges")

    def test_three_edges(self):
        self.fails("presses", make(300, 0, {10: [1], 20: [0], 30: [1]}), "3 edges")

    def test_presses_end_at_the_other_level(self):
        self.fails("presses", make(300, 0, {10: [1], 20: [1]}), "while the level was already")

    def test_presses_edges_without_alternation(self):
        self.fails("presses", make(300, 0, {10: [0], 20: [1]}), "while the level was already")

    def test_first_edge_too_early(self):
        for first in (0, 1, 4):
            self.fails("presses", presses(0, first, 20), "stable samples must come first")

    def test_edges_in_one_sample(self):
        self.fails("presses", make(300, 0, {10: [1, 0]}), "same sample")
        self.fails("presses", make(300, 0, {10: [1, 0], 11: [1, 0]}), "presses needs exactly 2")

    def test_tail_too_short(self):
        for second in (297, 298, 299):
            self.fails("presses", presses(0, 10, second), "samples after the second edge")

    def test_raw_does_not_follow_the_edge(self):
        lines = presses()
        index = lines.index(sample(10, 1))
        lines[index] = sample(10, 0)
        self.fails("presses", lines, "edges leave the level")
        lines = presses()
        index = lines.index(sample(15, 1))
        lines[index] = sample(15, 0)
        self.fails("presses", lines, "edges leave the level")
        lines = presses()
        index = lines.index(sample(25, 0))
        lines[index] = sample(25, 1)
        self.fails("presses", lines, "edges leave the level")

    def test_state_mismatch_race(self):
        lines = presses()
        index = lines.index(sample(10, 1))
        lines[index] = sample(10, 0, "state-mismatch")
        self.fails("presses", lines, "state-mismatch")

    def test_edge_lines(self):
        for bad in (
            "edge sample=10 raw=2 age_us=5",
            "edge sample=10 raw=1 age_us=-5",
            "edge sample=10 raw=1 age_us=05",
            "edge sample=10 raw=1",
            "edge sample=10 raw=1 age_us=5 ",
            "edge  sample=10 raw=1 age_us=5",
            "edge sample=10 raw=1 age_us=none",
        ):
            lines = presses()
            index = lines.index(sample(10, 1))
            lines[index - 1] = bad
            self.fails("presses", lines, "not a line")

    def test_edge_of_another_sample(self):
        lines = presses()
        index = lines.index(sample(10, 1))
        lines[index - 1] = "edge sample=11 raw=1 age_us=5"
        self.fails("presses", lines, "edge of sample 11 before the line of sample 10")

    def test_edge_after_the_samples(self):
        lines = presses()
        lines.insert(len(lines) - 1, "edge sample=299 raw=1 age_us=5")
        self.fails("presses", lines, "edge after the last sample")

    def test_edge_after_its_sample(self):
        lines = presses()
        index = lines.index(sample(10, 1))
        lines[index - 1], lines[index] = lines[index], lines[index - 1]
        self.fails("presses", lines, "edge of sample 10 before the line of sample 11")

    def test_stray_lines(self):
        for extra in ("", "micprobe: input ends", "sample=3", " ", "edge", "opens=1 failures=0"):
            lines = quiet()
            lines.insert(10, extra)
            errors = errors_of("quiet", lines)
            self.assertTrue(errors, repr(extra))

    def test_file_format(self):
        good = text(quiet())
        self.assertEqual(errors_of("quiet", good, raw=True), [])
        self.fails("quiet", good[:-1], "newline", raw=True)
        self.fails("quiet", good.replace("\n", "\r\n"), "not a line", raw=True)
        self.fails("quiet", "", "the first line", raw=True)
        self.fails("quiet", "\n", "the first line", raw=True)
        self.fails("quiet", good + "\n", "after the final line", raw=True)

    def test_supervisor_stderr(self):
        good = START.format(20) + "\n" + END + "\n"
        self.assertEqual(errors_of("quiet", quiet(), stderr=good), [])
        for bad in (
            "",
            START.format(20) + "\n",
            START.format(50) + "\n" + END + "\n",
            START.format(20) + "\n" + END + "\nmicprobe: boom\n",
            "micprobe: boom\n" + good,
            START.format(20) + "\nbench-supervise: lifetime over, TERM to child 4242\n" + END + "\n",
            START.format(20) + "\n" + END.replace("status: 0", "status: 4") + "\n",
            START.format(20) + "\n" + END.replace("4242", "4243") + "\n",
            START.format(20) + "\n" + END,
        ):
            self.assertTrue(errors_of("quiet", quiet(), stderr=bad), repr(bad))
        self.assertTrue(errors_of("presses", presses(), stderr=good))


class Command(unittest.TestCase):
    def run_main(self, args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = mute_log_check.main(args)
        return code, out.getvalue()

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def path(self, name, content, binary=False):
        path = os.path.join(self.dir.name, name)
        with open(path, "wb" if binary else "w") as handle:
            handle.write(content)
        return path

    def test_pass_and_fail(self):
        log = self.path("log", text(presses()))
        code, out = self.run_main(["presses", log, "--exit-code", "0"])
        self.assertEqual(code, 0)
        self.assertTrue(out.startswith("PASS: presses:"))
        self.assertIn("nothing about which level is muted", out)
        code, out = self.run_main(["presses", log, "--exit-code", "4"])
        self.assertEqual(code, 1)
        self.assertIn("FAIL: exit status 4", out)

    def test_wrong_mode_fails(self):
        log = self.path("log", text(quiet()))
        code, out = self.run_main(["presses", log, "--exit-code", "0"])
        self.assertEqual(code, 1)

    def test_exit_code_is_required(self):
        log = self.path("log", text(quiet()))
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as raised:
            self.run_main(["quiet", log])
        self.assertEqual(raised.exception.code, 2)

    def test_missing_file(self):
        code, out = self.run_main(["quiet", os.path.join(self.dir.name, "none"), "--exit-code", "0"])
        self.assertEqual(code, 1)
        self.assertIn("cannot read", out)

    def test_not_ascii(self):
        log = self.path("log", text(quiet()).encode() + b"\xff\n", binary=True)
        code, out = self.run_main(["quiet", log, "--exit-code", "0"])
        self.assertEqual(code, 1)
        self.assertIn("not ASCII", out)

    def test_huge_file(self):
        log = self.path("log", b"x" * (mute_log_check.MAX_BYTES + 1), binary=True)
        code, out = self.run_main(["quiet", log, "--exit-code", "0"])
        self.assertEqual(code, 1)
        self.assertIn("longer than", out)

    def test_stderr_file(self):
        log = self.path("log", text(quiet()))
        err = self.path("err", START.format(20) + "\n" + END + "\n")
        kernel = self.path("kernel", "boot\n")
        after = self.path("after", "boot\n")
        args = ["quiet", log, "--exit-code", "0", "--kernel", kernel, after, "--stderr"]
        self.assertEqual(self.run_main(args + [err])[0], 0)
        err = self.path("err2", START.format(20) + "\n")
        self.assertEqual(self.run_main(args + [err])[0], 1)
        missing = os.path.join(self.dir.name, "none")
        self.assertEqual(self.run_main(args + [missing])[0], 1)

    def test_supervised_quiet_requires_full_kernel_logs(self):
        log = self.path("log", text(quiet()))
        err = self.path("err", START.format(20) + "\n" + END + "\n")
        args = ["quiet", log, "--exit-code", "0", "--stderr", err]
        code, out = self.run_main(args)
        self.assertEqual(code, 1)
        self.assertIn("--kernel", out)
        before = self.path("before", "[ 1.0] watchdog enabled\n")
        for after in ("", "different\n", "[ 1.0] watchdog enabled\nincomplete"):
            with self.subTest(after=after):
                code, _ = self.run_main(args + ["--kernel", before, self.path("after", after)])
                self.assertEqual(code, 1)
        blank = self.path("blank", "\n")
        self.assertEqual(self.run_main(args + ["--kernel", blank, self.path("empty", "\n")])[0], 1)
        self.assertEqual(self.run_main(args + ["--kernel", before, before])[0], 1)

    def test_clean_probe_cannot_clear_a_previous_interrupt_fault(self):
        for fault in ("failed to clear irq -110", "failed to get GPIO state: -5"):
            with self.subTest(fault=fault):
                baseline = f"[ 2.0] {fault} private\n"
                before = self.path("before", baseline)
                after = self.path("after", baseline + "[ 3.0] ready\n")
                log = self.path("log", text(quiet()))
                err = self.path("err", START.format(20) + "\n" + END + "\n")
                code, out = self.run_main(["quiet", log, "--exit-code", "0", "--stderr", err,
                                           "--kernel", before, after])
                self.assertEqual(code, 1)
                self.assertIn("kernel baseline", out)
                self.assertNotIn("private", out)

    def test_clean_probe_cannot_hide_new_kernel_errors(self):
        baseline = "[ 1.0] watchdog enabled\n"
        before = self.path("before", baseline)
        log = self.path("log", text(quiet()))
        err = self.path("err", START.format(20) + "\n" + END + "\n")
        args = ["quiet", log, "--exit-code", "0", "--stderr", err, "--kernel", before]
        for message in (
            "gpio-keys keys0: failed to get gpio state: -110", "failed to get GPIO state",
            "CPLD", "i2c timeout", "failed to clear irq", "watchdog", "Oops:",
            "hung task", "task stuck blocked for more than 120 seconds", "kernel panic",
        ):
            with self.subTest(message=message):
                after = self.path("after", baseline + "[ 5.0] " + message + " private\n")
                code, out = self.run_main(args + [after])
                self.assertEqual(code, 1)
                self.assertIn("kernel", out)
                self.assertNotIn("private", out)
        after = self.path("after", baseline + "[ 5.0] unrelated notice\n")
        self.assertEqual(self.run_main(args + [after])[0], 0)

    def cases(self):
        return [("quiet", quiet(0)), ("quiet", quiet(1)), ("presses", presses(0)), ("presses", presses(1))]

    def supervised(self, mode, lines, stderr=None, before=BASELINE, after=READY, exit_code=0):
        if stderr is None:
            stderr = START.format(DEADLINES[mode]) + "\n" + END + "\n"
        return self.run_main([mode, self.path("log", text(lines)), "--exit-code", str(exit_code),
                              "--stderr", self.path("err", stderr),
                              "--kernel", self.path("before", before), self.path("after", after)])

    def assert_rejected(self, result, needle):
        code, out = result
        self.assertEqual(code, 1)
        self.assertIn(needle, out)
        self.assertNotIn("PASS", out)
        self.assertNotIn("private", out)

    def test_supervised_runs_accept_valid_snapshots(self):
        for index, (mode, lines) in enumerate(self.cases()):
            with self.subTest(case=index):
                code, out = self.supervised(mode, lines)
                self.assertEqual(code, 0)
                self.assertTrue(out.startswith(f"PASS: {mode}:"))
                self.assertNotIn("unchecked", out)
                self.assertNotIn("private", out)

    def test_supervised_runs_require_both_kernel_snapshots(self):
        before = self.path("before", BASELINE)
        after = self.path("after", READY)
        missing = os.path.join(self.dir.name, "none")
        for index, (mode, lines) in enumerate(self.cases()):
            log = self.path("log", text(lines))
            err = self.path("err", START.format(DEADLINES[mode]) + "\n" + END + "\n")
            args = [mode, log, "--exit-code", "0", "--stderr", err]
            with self.subTest(case=index, kernel="absent"):
                self.assert_rejected(self.run_main(args), "needs --kernel BEFORE AFTER")
            for pair in ([missing, after], [before, missing], [missing, missing]):
                with self.subTest(case=index, kernel=len(pair), missing=pair.count(missing)):
                    self.assert_rejected(self.run_main(args + ["--kernel"] + pair), "cannot read")
            with self.subTest(case=index, kernel="one path"):
                with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as raised:
                    self.run_main(args + ["--kernel", before])
                self.assertEqual(raised.exception.code, 2)

    def test_supervised_presses_reject_an_invalid_baseline(self):
        incomplete = "missing, incomplete or rotated kernel log baseline"
        fault = "kernel baseline already contains"
        for before, needle in (
            ("", incomplete),
            ("\n", incomplete),
            (" \n", incomplete),
            ("[ 1.0] watchdog enabled private", incomplete),
            ("[ 2.0] failed to clear irq -110 private\n", fault),
            ("[ 2.0] failed to get GPIO state private\n", fault),
        ):
            for start in (0, 1):
                with self.subTest(before=before, start=start):
                    result = self.supervised("presses", presses(start), before=before, after=before + "[ 3.0] ready private\n")
                    self.assert_rejected(result, needle)

    def test_supervised_presses_reject_truncated_or_rotated_snapshots(self):
        for after in (
            "",
            BASELINE[:-1],
            BASELINE[:10],
            "[ 9.0] rotated private\n",
            "[ 9.0] rotated private\n" + BASELINE,
            BASELINE + "[ 2.0] incomplete private",
        ):
            for start in (0, 1):
                with self.subTest(after=after, start=start):
                    result = self.supervised("presses", presses(start), after=after)
                    self.assert_rejected(result, "missing, incomplete or rotated kernel log baseline")

    def test_supervised_presses_reject_one_file_for_both_snapshots(self):
        before = self.path("before", BASELINE)
        hard = os.path.join(self.dir.name, "hard")
        soft = os.path.join(self.dir.name, "soft")
        os.link(before, hard)
        os.symlink(before, soft)
        err = self.path("err", START.format(50) + "\n" + END + "\n")
        for start in (0, 1):
            log = self.path("log", text(presses(start)))
            for other in (before, hard, soft):
                with self.subTest(start=start, other=os.path.basename(other)):
                    result = self.run_main(["presses", log, "--exit-code", "0", "--stderr", err, "--kernel", before, other])
                    self.assert_rejected(result, "separate files")

    def test_supervised_presses_reject_new_kernel_warnings(self):
        for message in (
            "gpio-keys keys0: failed to get gpio state: -110",
            "failed to clear irq -110",
            "i2c i2c-1: timeout waiting for bus ready",
            "CPLD status read failed",
            "WARNING: CPU: 0 PID: 1 at drivers/gpio/gpiolib.c:1234",
            "BUG: scheduling while atomic",
        ):
            for start in (0, 1):
                with self.subTest(message=message, start=start):
                    result = self.supervised("presses", presses(start), after=BASELINE + "[ 5.0] " + message + " private\n")
                    self.assert_rejected(result, "new kernel message")
        after = BASELINE + "[ 4.0] ready private\n[ 5.0] i2c timeout private\n"
        self.assert_rejected(self.supervised("presses", presses(), after=after), "delta line 2")
        after = BASELINE + "[ 5.0] unrelated notice private\n"
        self.assertEqual(self.supervised("presses", presses(), after=after)[0], 0)

    def test_supervised_runs_reject_a_mismatched_supervisor(self):
        good = START.format(50) + "\n" + END + "\n"
        for seconds in (0, 20, 49, 51, 300):
            with self.subTest(seconds=seconds):
                result = self.supervised("presses", presses(), stderr=START.format(seconds) + "\n" + END + "\n")
                self.assert_rejected(result, "lifetime")
        self.assert_rejected(self.supervised("quiet", quiet(), stderr=START.format(50) + "\n" + END + "\n"), "lifetime")
        for stderr, needle in (
            (START.format(50) + "\n" + END.replace("4242", "4243") + "\n", "another child"),
            (START.format(50) + "\n" + END.replace("status: 0", "status: 4") + "\n", "supervisor end line"),
            (START.format(50) + "\n" + END.replace("4242 reaped", "4242 killed") + "\n", "supervisor end line"),
            (START.format(50) + "\n", "exactly two lines"),
            (START.format(50) + "\n" + END, "exactly two lines"),
            (good + "micprobe: boom\n", "exactly two lines"),
            ("micprobe: boom\n" + good, "exactly two lines"),
            ("", "exactly two lines"),
        ):
            for start in (0, 1):
                with self.subTest(stderr=stderr, start=start):
                    self.assert_rejected(self.supervised("presses", presses(start), stderr=stderr), needle)
        for code in (1, 4, 124, 125, 143):
            with self.subTest(code=code):
                self.assert_rejected(self.supervised("presses", presses(), exit_code=code), f"exit status {code}")

    def test_supervised_presses_keep_the_probe_limits(self):
        footer = presses()
        footer[-1] = "opens=2 failures=0"
        for lines, needle in (
            (presses(count=299), "299 samples"),
            (presses(count=301), "301 samples"),
            (quiet(), "50 samples"),
            (make(300), "0 edges"),
            (make(300, 0, {10: [1]}), "1 edges"),
            (make(300, 0, {10: [1], 20: [0], 30: [1]}), "3 edges"),
            (presses(0, 4, 20), "stable samples must come first"),
            (presses(0, 10, 298), "samples after the second edge"),
            (footer, "is missing"),
        ):
            with self.subTest(needle=needle):
                self.assert_rejected(self.supervised("presses", lines), needle)

    def test_probe_only_runs_keep_their_warnings(self):
        before = self.path("before", BASELINE)
        after = self.path("after", READY)
        rotated = self.path("rotated", "[ 9.0] rotated private\n")
        for index, (mode, lines) in enumerate(self.cases()):
            log = self.path("log", text(lines))
            with self.subTest(case=index):
                code, out = self.run_main([mode, log, "--exit-code", "0"])
                self.assertEqual(code, 0)
                self.assertEqual(out.splitlines()[1:], [
                    "probe output only, supervisor unchecked",
                    "kernel log unchecked",
                    "raw levels only: this says nothing about which level is muted",
                ])
                code, out = self.run_main([mode, log, "--exit-code", "0", "--kernel", before, after])
                self.assertEqual(code, 0)
                self.assertEqual(out.splitlines()[1:], [
                    "probe output only, supervisor unchecked",
                    "raw levels only: this says nothing about which level is muted",
                ])
                self.assert_rejected(self.run_main([mode, log, "--exit-code", "0", "--kernel", before, rotated]), "rotated")

    def test_output_is_capped(self):
        lines = [HEADER] + [f"junk {n}" for n in range(100)] + [FOOTER]
        log = self.path("log", text(lines))
        code, out = self.run_main(["quiet", log, "--exit-code", "0"])
        self.assertEqual(code, 1)
        self.assertIn("more", out.splitlines()[-1])
        self.assertLessEqual(len(out.splitlines()), 21)


if __name__ == "__main__":
    unittest.main()

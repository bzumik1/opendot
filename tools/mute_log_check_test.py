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

HEADERS = {
    "quiet": "input=/dev/input/event0 polarity=unverified source=events-once state=kernel-cache",
    "presses": "input=/dev/input/event0 polarity=unverified source=events-presses state=kernel-cache samples=300 interval_ms=100",
}
BARE_PRESSES = "input=/dev/input/event0 polarity=unverified source=events-presses state=kernel-cache"
SCHEDULE = " samples=300 interval_ms=100"
ONCE = HEADERS["quiet"]
PRESSES = HEADERS["presses"]
SOURCES = {"quiet": "events-once", "presses": "events-presses"}
FOOTER = "opens=1 failures=0"
START = "bench-supervise: child 4242 of supervisor 4240, lifetime {} s, then TERM, KILL after 5 s"
END = "bench-supervise: child 4242 reaped: exit status: 0"
BASELINE = "[ 1.0] watchdog enabled private\n"
READY = BASELINE + "[ 2.0] ready private\n"
DEADLINES = {"quiet": 20, "presses": 50}
IRQ_FAULTS = (
    'irq 18: nobody cared (try booting with the "irqpoll" option)',
    "irq event 18: bogus return value 80",
    "Disabling IRQ #18",
)
IRQ_PREFIXES = ("[ 5.0] ", "[   12.345678] ", "<3>[ 5.0] ", "<0>[ 5.0] ", "kern  :err   : [ 5.0] ", "")
IRQ_CONTROLS = (
    "irq 18: handler registered",
    "irq event 18: handled",
    "IRQ lockup detection disabled",
    "Disabling IRQ lockup detection",
    "Misrouted IRQ fixup support enabled.",
    "nobody cared",
    "bogus return value 80",
)
IRQ_WORDS = ("irq", "nobody", "cared", "bogus", "disabling", "handler", "lockup", "misrouted")
GROUPS = ((10, 12, 11), (20, 22, 21))
BAD_STATUSES = (
    "ok",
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


def sample(n, raw, status=None, readings="[Unknown]", name="gpio-keys"):
    if status is None:
        status = "verifying" if n == 0 else "polarity-unverified"
    return f"sample={n} readings={readings} raw={raw} status={status} name={name}"


def make(count, start=0, flips=None, changed=(), header=ONCE):
    flips = flips or {}
    lines = [header]
    level = start
    for n in range(count):
        for raw in flips.get(n, []):
            lines.append(f"edge sample={n} raw={raw} age_us={1200 + n}")
            level = raw
        lines.append(sample(n, level, "changed" if n in changed else None))
    lines.append(FOOTER)
    return lines


def quiet(raw=0):
    return make(50, raw)


def span(groups):
    return {n for begin, end, _ in groups for n in range(begin, end + 1)}


def presses(start=0, groups=GROUPS, count=300):
    flips = {}
    level = start
    for _, _, edge_at in groups:
        level = 1 - level
        flips[edge_at] = [level]
    return make(count, start, flips, span(groups), PRESSES)


BASES = {"quiet": quiet, "presses": presses}


def text(lines):
    return "\n".join(lines) + "\n"


def errors_of(mode, lines, exit_code=0, stderr=None, raw=False):
    return mute_log_check.check(mode, lines if raw else text(lines), exit_code, stderr)[0]


def at(lines, n):
    return next(index for index, line in enumerate(lines) if line.startswith(f"sample={n} "))


class Accepts(unittest.TestCase):
    def accepted(self, groups, count=300):
        for start in (0, 1):
            with self.subTest(start=start, groups=groups):
                self.assertEqual(errors_of("presses", presses(start, groups, count)), [])

    def test_quiet_either_level(self):
        for raw in (0, 1):
            self.assertEqual(errors_of("quiet", quiet(raw)), [])

    def test_presses_either_direction(self):
        self.accepted(GROUPS)

    def test_levels_follow_the_pattern(self):
        for start in (0, 1):
            lines = presses(start)
            self.assertIn(sample(15, 1 - start), lines)
            self.assertIn(sample(10, start, "changed"), lines)
            self.assertIn(sample(12, 1 - start, "changed"), lines)
            self.assertIn(sample(22, start, "changed"), lines)
            self.assertIn(sample(299, start), lines)

    def test_repeated_held_samples(self):
        for start in (0, 1):
            lines = presses(start, ((10, 12, 11), (200, 202, 201)))
            for n in range(13, 200):
                self.assertIn(sample(n, 1 - start), lines)
            self.assertEqual(errors_of("presses", lines), [])

    def test_the_edge_anywhere_in_a_group(self):
        for first in (10, 11, 12):
            for second in (20, 21, 22):
                self.accepted(((10, 12, first), (20, 22, second)))

    def test_groups_of_one_sample(self):
        self.accepted(((10, 10, 10), (20, 20, 20)))
        self.accepted(((10, 10, 10), (20, 22, 21)))
        self.accepted(((10, 12, 12), (20, 20, 20)))

    def test_long_groups(self):
        self.accepted(((10, 40, 10), (60, 90, 90)))
        self.accepted(((10, 40, 25), (60, 90, 61)))

    def test_one_stable_sample_between_the_groups(self):
        self.accepted(((10, 11, 11), (13, 14, 13)))
        self.accepted(((10, 10, 10), (12, 12, 12)))

    def test_presses_at_the_limits(self):
        self.accepted(((5, 5, 5), (7, 7, 7)))
        self.accepted(((5, 5, 5), (296, 296, 296)))
        self.accepted(((5, 6, 6), (295, 296, 295)))

    def test_summary_claims_only_the_pattern(self):
        summary = mute_log_check.check("presses", text(presses()), 0)[1]
        self.assertNotIn("muted", summary)
        self.assertNotIn("press", summary)
        self.assertIn("2 groups of changed samples with one edge each", summary)
        self.assertIn("to raw 1 in sample 11", summary)
        self.assertIn("to raw 0 in sample 21", summary)
        self.assertIn("277 stable samples after the last group", summary)
        summary = mute_log_check.check("presses", text(presses(1)), 0)[1]
        self.assertIn("to raw 0 in sample 11", summary)
        self.assertIn("to raw 1 in sample 21", summary)

    def test_supervisor_stderr(self):
        for mode, seconds in (("quiet", 20), ("presses", 50)):
            self.assertEqual(errors_of(mode, BASES[mode](), stderr=START.format(seconds) + "\n" + END + "\n"), [])


class Fails(unittest.TestCase):
    def fails(self, mode, lines, needle, **kw):
        errors = errors_of(mode, lines, **kw)
        self.assertTrue(errors, f"accepted: {needle}")
        self.assertTrue(any(needle in error for error in errors), f"{needle!r} not in {errors}")

    def test_exit_status(self):
        for mode in BASES:
            for code in (1, 2, 3, 4, 124, 125, 143):
                self.fails(mode, BASES[mode](), f"exit status {code}", exit_code=code)

    def test_all_reads_failed_with_exit_zero(self):
        for mode, count in (("quiet", 50), ("presses", 300)):
            lines = [HEADERS[mode]]
            for n in range(count):
                lines.append(f"sample={n} readings=[Unknown] raw=none status=open-failed:PermissionDenied name=none")
            lines.append(f"opens=0 failures={count}")
            errors = errors_of(mode, lines)
            self.assertTrue(errors)
            self.assertTrue(any("opens=1 failures=0" in e for e in errors))
            self.assertTrue(any("raw none with status open-failed:PermissionDenied" in e for e in errors))

    def test_header(self):
        for mode, header in HEADERS.items():
            source = SOURCES[mode]
            for bad in (
                header.replace("unverified", "set-is-muted"),
                header.replace("unverified", "set-is-unmuted"),
                header.replace(source, "events"),
                header.replace(source, "poll"),
                header.replace(source, "direct"),
                header.replace(source, "events-press"),
                header.replace(source, "events-presses-2"),
                header.replace("event0", "event1"),
                header.replace("kernel-cache", "cpld-register"),
                header + " ",
                " " + header,
                "",
            ):
                lines = BASES[mode]()
                lines[0] = bad
                self.fails(mode, lines, "the first line")

    def test_header_of_the_other_mode(self):
        for mode, other in (("quiet", "presses"), ("presses", "quiet")):
            lines = BASES[mode]()
            lines[0] = HEADERS[other]
            self.fails(mode, lines, "the first line")
            self.fails(mode, lines, SOURCES[mode])

    def test_presses_header_needs_the_exact_schedule(self):
        for bad in (
            BARE_PRESSES,
            BARE_PRESSES + " samples=300",
            BARE_PRESSES + " interval_ms=100",
            BARE_PRESSES + " interval_ms=100 samples=300",
            BARE_PRESSES + " samples=50 interval_ms=100",
            BARE_PRESSES + " samples=299 interval_ms=100",
            BARE_PRESSES + " samples=301 interval_ms=100",
            BARE_PRESSES + " samples=0300 interval_ms=100",
            BARE_PRESSES + " samples=300 interval_ms=99",
            BARE_PRESSES + " samples=300 interval_ms=101",
            BARE_PRESSES + " samples=300 interval_ms=1000",
            BARE_PRESSES + "  samples=300 interval_ms=100",
            BARE_PRESSES + " samples=300  interval_ms=100",
            BARE_PRESSES + SCHEDULE + " ",
            BARE_PRESSES + SCHEDULE + SCHEDULE,
            BARE_PRESSES + SCHEDULE + " extra=1",
        ):
            with self.subTest(header=bad):
                lines = presses()
                lines[0] = bad
                self.fails("presses", lines, "the first line")

    def test_quiet_header_takes_no_schedule(self):
        lines = quiet()
        lines[0] = HEADERS["quiet"] + SCHEDULE
        self.fails("quiet", lines, "the first line")

    def test_header_missing(self):
        for mode in BASES:
            self.fails(mode, BASES[mode]()[1:], "the first line")

    def test_footer(self):
        for mode in BASES:
            for bad in ("opens=2 failures=0", "opens=1 failures=1", "opens=0 failures=0", "opens=1 failures=0 ", "failures=0 opens=1"):
                lines = BASES[mode]()
                lines[-1] = bad
                self.fails(mode, lines, "is missing")
            self.fails(mode, BASES[mode]()[:-1], "is missing")

    def test_text_after_the_footer(self):
        for mode in BASES:
            self.fails(mode, BASES[mode]() + ["sample=50 readings=[Unknown] raw=0 status=polarity-unverified name=gpio-keys"], "after the final line")
            self.fails(mode, BASES[mode]() + [FOOTER], "after the final line")

    def test_sample_count(self):
        self.fails("quiet", make(49), "49 samples")
        self.fails("quiet", make(51), "51 samples")
        self.fails("presses", presses(count=299), "299 samples")
        self.fails("presses", presses(count=301), "301 samples")
        self.fails("presses", quiet(), "50 samples")
        self.fails("quiet", presses(), "300 samples")

    def test_sample_numbers(self):
        for mode in BASES:
            lines = BASES[mode]()
            lines[10] = lines[10].replace("sample=9 ", "sample=10 ")
            self.fails(mode, lines, "expected 9")
            lines = BASES[mode]()
            lines[10], lines[11] = lines[11], lines[10]
            self.fails(mode, lines, "expected")
            lines = BASES[mode]()
            lines[11] = lines[10]
            self.fails(mode, lines, "expected 10")
            lines = BASES[mode]()
            lines[3] = lines[3].replace("sample=2 ", "sample=02 ")
            self.fails(mode, lines, "not a line")

    def test_every_status_but_the_expected_one(self):
        for status in BAD_STATUSES + ("changed",):
            lines = quiet()
            lines[20] = lines[20].replace("status=polarity-unverified", f"status={status}")
            self.fails("quiet", lines, "line 21")

    def test_every_status_but_the_allowed_ones(self):
        for status in BAD_STATUSES:
            with self.subTest(status=status):
                lines = presses()
                index = at(lines, 40)
                lines[index] = lines[index].replace("status=polarity-unverified", f"status={status}")
                self.fails("presses", lines, f"line {index + 1}")
                lines = presses()
                index = at(lines, 12)
                lines[index] = lines[index].replace("status=changed", f"status={status}")
                self.fails("presses", lines, f"line {index + 1}")
                lines = presses()
                index = at(lines, 11)
                lines[index] = lines[index].replace("status=changed", f"status={status}")
                self.fails("presses", lines, f"line {index + 1}")

    def test_first_sample_status(self):
        for mode in BASES:
            for status in ("polarity-unverified", "events-lost", "changed"):
                lines = BASES[mode]()
                lines[1] = sample(0, 0, status)
                self.fails(mode, lines, "expected verifying")

    def test_readings(self):
        for mode in BASES:
            for bad in ("[Muted]", "[Unmuted]", "[]", "[Unknown, Unknown]", "[Unknown, Muted]", "[Muted, Unknown]"):
                lines = BASES[mode]()
                lines[5] = sample(4, 0, readings=bad)
                self.fails(mode, lines, "readings")

    def test_readings_in_a_changed_sample(self):
        lines = presses()
        lines[at(lines, 12)] = sample(12, 1, "changed", readings="[Muted]")
        self.fails("presses", lines, "readings")

    def test_name(self):
        for mode in BASES:
            for bad in ("none", "gpio-keys-2", "gpio-keys ", "GPIO-KEYS", ""):
                lines = BASES[mode]()
                lines[5] = sample(4, 0, name=bad)
                self.fails(mode, lines, "name")

    def test_raw_values(self):
        for mode in BASES:
            for bad in ("none", "2", "-1", "01"):
                lines = BASES[mode]()
                lines[5] = sample(4, 0).replace("raw=0", f"raw={bad}")
                self.fails(mode, lines, "expected 0 or 1")
            lines = BASES[mode]()
            lines[5] = sample(4, 0).replace("raw=0", "raw=")
            self.fails(mode, lines, "not a line")

    def test_quiet_with_an_edge(self):
        lines = make(50, 0, {20: [1]})
        self.fails("quiet", lines, "1 edges")

    def test_quiet_with_a_pulse_in_one_sample(self):
        lines = make(50, 0, {20: [1, 0]})
        self.fails("quiet", lines, "2 edges")

    def test_quiet_with_a_changed_sample(self):
        self.fails("quiet", make(50, 0, {}, {20}), "status changed, expected polarity-unverified")
        self.fails("quiet", make(50, 0, {20: [1]}, {20}), "status changed, expected polarity-unverified")
        self.fails("quiet", make(50, 0, {20: [1]}, {20}), "1 edges")

    def test_quiet_raw_changes_without_an_edge(self):
        lines = quiet()
        lines[30] = sample(29, 1)
        self.fails("quiet", lines, "the raw value changes")
        self.fails("quiet", lines, "edges leave the level")

    def test_quiet_first_sample_differs(self):
        lines = quiet()
        lines[1] = sample(0, 1)
        self.fails("quiet", lines, "the raw value changes")

    def test_no_changed_samples(self):
        self.fails("presses", make(300, header=PRESSES), "0 groups of changed samples")
        self.fails("presses", make(300, 0, {10: [1], 20: [0]}, (), PRESSES), "0 groups of changed samples")

    def test_one_group(self):
        lines = presses(0, GROUPS[:1])
        self.fails("presses", lines, "1 groups of changed samples")
        self.fails("presses", lines, "the final raw is 1, expected 0")
        self.fails("presses", presses(1, GROUPS[:1]), "the final raw is 0, expected 1")

    def test_three_groups(self):
        for start in (0, 1):
            self.fails("presses", presses(start, GROUPS + ((30, 32, 31),)), "3 groups of changed samples")
            self.fails("presses", presses(start, GROUPS + ((30, 32, 31),)), "the final raw")

    def test_groups_that_touch_are_one_group(self):
        lines = presses(0, ((10, 12, 11), (13, 15, 14)))
        self.fails("presses", lines, "1 groups of changed samples")
        self.fails("presses", lines, "has 2 edges")

    def test_a_group_without_an_edge(self):
        lines = make(300, 0, {11: [1]}, span(GROUPS), PRESSES)
        self.fails("presses", lines, "group 2, samples 20 to 22, has 0 edges")
        self.fails("presses", lines, "the final raw is 1, expected 0")
        lines = make(300, 0, {21: [1]}, span(GROUPS), PRESSES)
        self.fails("presses", lines, "group 1, samples 10 to 12, has 0 edges")

    def test_a_group_with_two_edges(self):
        lines = make(300, 0, {11: [1, 0], 21: [1], 22: [0]}, span(GROUPS), PRESSES)
        self.fails("presses", lines, "group 1, samples 10 to 12, has 2 edges")
        lines = make(300, 0, {11: [1], 12: [0], 21: [1]}, span(GROUPS), PRESSES)
        self.fails("presses", lines, "group 1, samples 10 to 12, has 2 edges")
        lines = make(300, 0, {11: [1], 21: [0], 22: [1]}, span(GROUPS), PRESSES)
        self.fails("presses", lines, "group 2, samples 20 to 22, has 2 edges")

    def test_an_edge_outside_the_changed_samples(self):
        groups = span(GROUPS)
        for edge_at in (0, 1, 4, 9, 13, 15, 19, 23, 150, 299):
            with self.subTest(edge_at=edge_at):
                lines = make(300, 0, {edge_at: [1], 21: [0]}, groups, PRESSES)
                self.fails("presses", lines, f"sample {edge_at}: 1 edges outside a changed sample")
                lines = make(300, 0, {11: [1], edge_at: [0]}, groups, PRESSES)
                self.fails("presses", lines, f"sample {edge_at}: 1 edges outside a changed sample")

    def test_extra_edges_after_a_valid_pattern(self):
        lines = make(300, 0, {11: [1], 21: [0], 250: [1], 251: [0]}, span(GROUPS), PRESSES)
        self.fails("presses", lines, "sample 250: 1 edges outside a changed sample")
        self.fails("presses", lines, "sample 251: 1 edges outside a changed sample")

    def test_the_first_sample_has_no_edge(self):
        lines = make(300, 0, {0: [1], 21: [0]}, span(GROUPS), PRESSES)
        self.fails("presses", lines, "sample 0: 1 edges outside a changed sample")
        lines = make(300, 1, {0: [0], 11: [1], 21: [0]}, span(GROUPS), PRESSES)
        self.fails("presses", lines, "sample 0: 1 edges outside a changed sample")

    def test_presses_end_at_the_other_level(self):
        self.fails("presses", make(300, 0, {11: [1], 21: [1]}, span(GROUPS), PRESSES), "while the level was already")

    def test_presses_edges_without_alternation(self):
        self.fails("presses", make(300, 0, {11: [0], 21: [1]}, span(GROUPS), PRESSES), "while the level was already")

    def test_first_group_too_early(self):
        for first in (0, 1, 2, 3, 4):
            with self.subTest(first=first):
                lines = presses(0, ((first, first, first), (20, 20, 20)))
                self.fails("presses", lines, "stable samples must come first")
                lines = presses(1, ((first, first + 1, first), (20, 20, 20)))
                self.fails("presses", lines, "stable samples must come first")

    def test_tail_too_short(self):
        for last in (297, 298, 299):
            with self.subTest(last=last):
                self.fails("presses", presses(0, ((10, 12, 11), (last, last, last))), "stable samples after the last changed sample")
                self.fails("presses", presses(1, ((10, 12, 11), (last, last, last))), "stable samples after the last changed sample")
        self.fails("presses", presses(0, ((10, 12, 11), (295, 299, 296))), "stable samples after the last changed sample")

    def test_the_raw_does_not_follow_the_edge(self):
        lines = presses()
        lines[at(lines, 11)] = sample(11, 0, "changed")
        self.fails("presses", lines, "edges leave the level")
        lines = presses()
        lines[at(lines, 10)] = sample(10, 1, "changed")
        self.fails("presses", lines, "edges leave the level")
        lines = presses()
        lines[at(lines, 15)] = sample(15, 0)
        self.fails("presses", lines, "edges leave the level")
        lines = presses()
        lines[at(lines, 25)] = sample(25, 1)
        self.fails("presses", lines, "edges leave the level")
        lines = presses()
        lines[at(lines, 21)] = sample(21, 1, "changed")
        self.fails("presses", lines, "edges leave the level")

    def test_a_status_race_in_a_group(self):
        for n in (10, 11, 12, 20, 21, 22):
            with self.subTest(n=n):
                lines = presses()
                index = at(lines, n)
                raw = lines[index].split("raw=")[1].split()[0]
                lines[index] = sample(n, raw, "state-mismatch")
                self.fails("presses", lines, "state-mismatch")

    def test_edge_lines(self):
        for bad in (
            "edge sample=11 raw=2 age_us=5",
            "edge sample=11 raw=1 age_us=-5",
            "edge sample=11 raw=1 age_us=05",
            "edge sample=11 raw=1",
            "edge sample=11 raw=1 age_us=5 ",
            "edge  sample=11 raw=1 age_us=5",
            "edge sample=11 raw=1 age_us=none",
        ):
            lines = presses()
            lines[at(lines, 11) - 1] = bad
            self.fails("presses", lines, "not a line")

    def test_edge_of_another_sample(self):
        lines = presses()
        lines[at(lines, 11) - 1] = "edge sample=12 raw=1 age_us=5"
        self.fails("presses", lines, "edge of sample 12 before the line of sample 11")

    def test_edge_after_the_samples(self):
        lines = presses()
        lines.insert(len(lines) - 1, "edge sample=299 raw=1 age_us=5")
        self.fails("presses", lines, "edge after the last sample")

    def test_edge_after_its_sample(self):
        lines = presses()
        index = at(lines, 11)
        lines[index - 1], lines[index] = lines[index], lines[index - 1]
        self.fails("presses", lines, "edge of sample 11 before the line of sample 12")

    def test_stray_lines(self):
        for mode in BASES:
            for extra in ("", "micprobe: input ends", "sample=3", " ", "edge", "opens=1 failures=0"):
                lines = BASES[mode]()
                lines.insert(10, extra)
                errors = errors_of(mode, lines)
                self.assertTrue(errors, repr(extra))

    def test_file_format(self):
        for mode in BASES:
            good = text(BASES[mode]())
            self.assertEqual(errors_of(mode, good, raw=True), [])
            self.fails(mode, good[:-1], "newline", raw=True)
            self.fails(mode, good.replace("\n", "\r\n"), "not a line", raw=True)
            self.fails(mode, "", "the first line", raw=True)
            self.fails(mode, "\n", "the first line", raw=True)
            self.fails(mode, good + "\n", "after the final line", raw=True)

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
        self.assertEqual(errors_of("presses", presses(), stderr=START.format(50) + "\n" + END + "\n"), [])


class Stale(unittest.TestCase):
    def fails(self, mode, lines, needle):
        errors = errors_of(mode, lines)
        self.assertTrue(any(needle in error for error in errors), f"{needle!r} not in {errors}")

    def old_presses(self, start=0, header=ONCE):
        return make(300, start, {10: [1 - start], 20: [start]}, (), header)

    def test_old_presses_log_is_rejected(self):
        for start in (0, 1):
            lines = self.old_presses(start)
            self.fails("presses", lines, "the first line")
            self.fails("presses", lines, "0 groups of changed samples")
            self.fails("presses", lines, "outside a changed sample")

    def test_presses_log_without_the_schedule_is_rejected(self):
        for start in (0, 1):
            lines = presses(start)
            lines[0] = BARE_PRESSES
            self.fails("presses", lines, "the first line")

    def test_old_body_under_the_new_header_is_rejected(self):
        for start in (0, 1):
            lines = self.old_presses(start, PRESSES)
            self.fails("presses", lines, "0 groups of changed samples")
            self.fails("presses", lines, "outside a changed sample")

    def test_new_body_under_the_old_header_is_rejected(self):
        for start in (0, 1):
            lines = presses(start)
            lines[0] = ONCE
            self.fails("presses", lines, "the first line")
            self.assertTrue(errors_of("presses", lines))

    def test_quiet_log_is_not_a_presses_log_and_back(self):
        self.fails("presses", quiet(), "the first line")
        self.fails("quiet", presses(), "the first line")
        lines = quiet()
        lines[0] = PRESSES
        self.fails("quiet", lines, "the first line")
        self.fails("quiet", lines, "events-once")

    def test_old_presses_log_is_not_quiet(self):
        self.fails("quiet", self.old_presses(), "2 edges")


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
        for mode, lines in (("presses", quiet()), ("quiet", presses())):
            log = self.path("log", text(lines))
            code, out = self.run_main([mode, log, "--exit-code", "0"])
            self.assertEqual(code, 1)
            self.assertNotIn("PASS", out)

    def test_presses_log_without_the_schedule_fails(self):
        lines = presses()
        lines[0] = BARE_PRESSES
        log = self.path("log", text(lines))
        code, out = self.run_main(["presses", log, "--exit-code", "0"])
        self.assertEqual(code, 1)
        self.assertNotIn("PASS", out)

    def test_old_presses_log_fails(self):
        log = self.path("log", text(make(300, 0, {10: [1], 20: [0]})))
        code, out = self.run_main(["presses", log, "--exit-code", "0"])
        self.assertEqual(code, 1)
        self.assertNotIn("PASS", out)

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

    def irq_lines(self):
        for fault in IRQ_FAULTS:
            for prefix in IRQ_PREFIXES:
                yield prefix + fault
            for variant in (fault.lower(), fault.upper(), fault.swapcase()):
                yield "[ 5.0] " + variant

    def assert_single_failure(self, result, needle):
        self.assert_rejected(result, needle)
        self.assertEqual(result[1].count("FAIL:"), 1)
        for word in IRQ_WORDS:
            self.assertNotIn(word, result[1].lower())

    def test_supervised_runs_reject_irq_faults_in_the_baseline(self):
        for index, (mode, lines) in enumerate(self.cases()):
            for line in self.irq_lines():
                with self.subTest(case=index, line=line):
                    before = BASELINE + line + " private\n"
                    result = self.supervised(mode, lines, before=before, after=before + "[ 6.0] ready private\n")
                    self.assert_single_failure(result, "kernel baseline already contains")

    def test_supervised_runs_reject_new_irq_faults(self):
        for index, (mode, lines) in enumerate(self.cases()):
            for line in self.irq_lines():
                with self.subTest(case=index, line=line):
                    result = self.supervised(mode, lines, after=READY + line + " private\n")
                    self.assert_single_failure(result, "new kernel message requires investigation at delta line 2")

    def test_new_irq_faults_report_their_delta_lines(self):
        after = (
            READY
            + "[ 3.0] irq 18: handler registered private\n"
            + "[ 4.0] Disabling IRQ #18 private\n"
            + "[ 5.0] ready again private\n"
            + "[ 6.0] IRQ EVENT 18: BOGUS RETURN VALUE 80 private\n"
        )
        expected = [
            "FAIL: new kernel message requires investigation at delta line 3",
            "FAIL: new kernel message requires investigation at delta line 5",
        ]
        for index, (mode, lines) in enumerate(self.cases()):
            with self.subTest(case=index):
                code, out = self.supervised(mode, lines, after=after)
                self.assertEqual(code, 1)
                self.assertEqual(out.splitlines(), expected)

    def test_a_line_matching_both_kernel_checks_is_reported_once(self):
        after = READY + "[ 3.0] WARNING: irq 18: nobody cared private\n"
        for index, (mode, lines) in enumerate(self.cases()):
            with self.subTest(case=index):
                self.assert_single_failure(self.supervised(mode, lines, after=after), "delta line 2")

    def test_other_irq_messages_are_not_faults(self):
        for index, (mode, lines) in enumerate(self.cases()):
            for control in IRQ_CONTROLS:
                with self.subTest(case=index, control=control):
                    before = BASELINE + "[ 1.5] " + control + " private\n"
                    after = before + "[ 2.0] " + control + " private\n"
                    code, out = self.supervised(mode, lines, before=before, after=after)
                    self.assertEqual(code, 0)
                    self.assertTrue(out.startswith("PASS"))
                    self.assertNotIn("private", out)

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
            (make(300, header=PRESSES), "0 groups of changed samples"),
            (presses(0, GROUPS[:1]), "1 groups of changed samples"),
            (presses(0, GROUPS + ((30, 32, 31),)), "3 groups of changed samples"),
            (presses(0, ((4, 4, 4), (20, 20, 20))), "stable samples must come first"),
            (presses(0, ((10, 12, 11), (297, 297, 297))), "stable samples after the last changed sample"),
            (make(300, 0, {10: [1], 20: [0]}), "the first line"),
            (make(300, 0, {15: [1], 25: [0]}, span(GROUPS), PRESSES), "outside a changed sample"),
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
        for mode in BASES:
            lines = [HEADERS[mode]] + [f"junk {n}" for n in range(100)] + [FOOTER]
            log = self.path("log", text(lines))
            code, out = self.run_main([mode, log, "--exit-code", "0"])
            self.assertEqual(code, 1)
            self.assertIn("more", out.splitlines()[-1])
            self.assertLessEqual(len(out.splitlines()), 21)


if __name__ == "__main__":
    unittest.main()

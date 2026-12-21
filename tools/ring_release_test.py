import importlib.util
import itertools
import pathlib
import unittest

spec = importlib.util.spec_from_file_location("ring_release", pathlib.Path(__file__).with_name("ring_release.py"))
ring_release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ring_release)

READY_TEXT = "panel: ring ready 12 modules 255 x [0 0 20]"
READY = f"{READY_TEXT}, 24 writes"
INITIAL = {"lp5036": "12 modules 0 x [0 0 0]", "is31fl3246": "12 modules 255 x [0 0 0]"}
TAKEN_FIVE = {
    "lp5036": "5 modules 0 x [0 0 0], 1 modules 255 x [0 0 0], 6 modules 0 x [0 0 0]",
    "is31fl3246": "12 modules 255 x [0 0 0]",
}
CHIPS = tuple(INITIAL)
FAILURES = ("panel: ring not written, i2c", "panel: ring not verified, i2c")
ABORT = "voice: run 25 aborting, the signalling failed, 0 frames sent"
FAULTY = "panel: signalling faulty, no run until it is verified"
VERIFIED = "panel: signalling verified, a new request may start a run"
SCENES = ("ready", "waiting", "volume", "idle")
MALFORMED = (
    "panel: ring",
    "panel: ring ",
    "panel: ring released",
    "panel: ring ready",
    "panel: ring unknown 12 modules 255 x [0 0 20], 24 writes",
    "panel: ringready 12 modules 255 x [0 0 20], 24 writes",
    "panel: rings ready 12 modules 255 x [0 0 20], 24 writes",
    "panel:ring ready 12 modules 255 x [0 0 20], 24 writes",
    "panel:  ring ready 12 modules 255 x [0 0 20], 24 writes",
    " panel: ring ready 12 modules 255 x [0 0 20], 24 writes",
    "x panel: ring ready 12 modules 255 x [0 0 20], 24 writes",
    "Panel: Ring Ready 12 modules 255 x [0 0 20], 24 writes",
    "PANEL: RING RELEASED 12 modules 0 x [0 0 0], 24 writes",
    "panel: ring not written",
    "panel: ring not written,",
    "panel: ring not written, ",
    "panel: ring not verified",
    "panel: ring not writtenx, i2c",
    "panel: ring not  written, i2c",
    "panel: ring not written i2c",
    "panel: ring not released",
    "panel: ring not released, i2c",
    "panel: ring not confirmed in time",
)


def release(chip, writes=24, state=None):
    return f"panel: ring released {state or INITIAL[chip]}, {writes} writes"


def scene(name, writes=24):
    return f"panel: ring {name} 12 modules 255 x [0 0 20], {writes} writes"


def ring(chip, *commands):
    model = ring_release.Ring(chip)
    for command in commands:
        model.act(command)
    return model


def newlines(lines):
    return [line + "\n" for line in lines]


def verdict(lines, since=0, chip="lp5036", *commands):
    return ring(chip, *commands).verdict(newlines(lines), since, READY_TEXT)


def state(lines, since=0, chip="lp5036", *commands, until=None):
    return ring(chip, *commands).state(newlines(lines), since, until)


def captured(chip, take):
    head = ["voice: run 25 starting", FAILURES[0], ABORT, FAULTY]
    if take:
        return ring(chip, "panel take 5", "panel give 5"), [*head, FAILURES[1]], len(head) + 1, release(chip, 24, TAKEN_FIVE[chip])
    return ring(chip, "panel fail 5 1"), head, 2, release(chip, 24)


def recovered(model, lines, anchor):
    return model.recovered(newlines(lines), 0, anchor, lines.index(VERIFIED))


class Verdict(unittest.TestCase):
    def test_the_release_after_the_ready_line_counts(self):
        for chip in CHIPS:
            self.assertEqual(verdict(["voice: run 5 streaming", READY, release(chip)], chip=chip), "released")

    def test_the_writes_may_be_any_positive_decimal_number(self):
        for chip in CHIPS:
            for writes in (1, 12, 24, 100, 1234):
                self.assertEqual(verdict([READY, release(chip, writes)], chip=chip), "released")
                self.assertEqual(verdict([f"{READY_TEXT}, {writes} writes", release(chip)], chip=chip), "released")

    def test_a_missing_release_keeps_waiting(self):
        for chip in CHIPS:
            self.assertEqual(verdict([READY], chip=chip), "waiting")
            self.assertEqual(verdict([READY, "voice: run 5 idle"], chip=chip), "waiting")

    def test_no_ready_line_is_not_released(self):
        for chip in CHIPS:
            self.assertEqual(verdict([release(chip)], chip=chip), "waiting")

    def test_a_release_of_an_older_run_does_not_count(self):
        for chip in CHIPS:
            old = release(chip, 12)
            self.assertEqual(verdict([old, READY], chip=chip), "waiting")
            self.assertEqual(verdict(["voice: run 4 idle", old, "voice: run 5 requested"], 1, chip), "waiting")

    def test_a_release_before_the_start_mark_does_not_count(self):
        for chip in CHIPS:
            self.assertEqual(verdict([release(chip, 12), READY], 1, chip), "waiting")
            self.assertEqual(verdict([READY, release(chip)], 1, chip), "waiting")

    def test_a_failure_after_the_ready_line_is_final(self):
        for chip in CHIPS:
            for text in ("not released, i2c", "not written, i2c", "not verified, i2c"):
                self.assertEqual(verdict([READY, f"panel: ring {text}"], chip=chip), "failed")

    def test_the_last_ring_line_decides(self):
        for chip in CHIPS:
            self.assertEqual(verdict([READY, release(chip), "panel: ring not verified, i2c"], chip=chip), "failed")
            self.assertEqual(verdict([READY, "panel: ring not written, i2c", release(chip)], chip=chip), "released")

    def test_the_latest_ready_line_starts_the_run(self):
        for chip in CHIPS:
            self.assertEqual(verdict([READY, release(chip), READY], chip=chip), "waiting")
            self.assertEqual(verdict([READY, release(chip), READY, release(chip)], chip=chip), "released")

    def test_a_bare_release_is_not_a_release(self):
        for chip in CHIPS:
            for line in ("panel: ring released", "panel: ring released ", "panel: ring released 12 modules", f"panel: ring released 12 modules {INITIAL[chip]}"):
                self.assertEqual(verdict([READY, line], chip=chip), "waiting")

    def test_the_writes_must_be_positive_decimal(self):
        for chip in CHIPS:
            for writes in ("0", "00", "01", "-1", "+1", "1.5", "1e1", "0x10", "", "x", "٢٤", "２４"):
                line = f"panel: ring released {INITIAL[chip]}, {writes} writes"
                self.assertEqual(verdict([READY, line], chip=chip), "waiting", writes)
            for line in (f"panel: ring released {INITIAL[chip]}, 24 write", f"panel: ring released {INITIAL[chip]}, 24", f"panel: ring released {INITIAL[chip]} 24 writes"):
                self.assertEqual(verdict([READY, line], chip=chip), "waiting", line)

    def test_a_release_with_other_text_around_it_is_not_a_release(self):
        for chip in CHIPS:
            for line in (f"{release(chip)} extra", f"{release(chip)} ", f"{release(chip)}\t", f"{release(chip)}, 5 writes", f"x {release(chip)}", f"panel: ring released {INITIAL[chip]}, 24 writes, {INITIAL[chip]}"):
                self.assertEqual(verdict([READY, line], chip=chip), "waiting", line)

    def test_a_ready_line_without_writes_does_not_start_the_run(self):
        for chip in CHIPS:
            for ready in (READY_TEXT, f"{READY_TEXT}, 0 writes", f"{READY_TEXT}, 24", f"{READY_TEXT} extra, 24 writes", f"{READY_TEXT}, 24 writes extra", f"{READY} ", f"{READY}\t"):
                self.assertEqual(verdict([ready, release(chip)], chip=chip), "waiting", ready)

    def test_a_ready_line_of_another_color_does_not_start_the_run(self):
        for chip in CHIPS:
            for ready in ("panel: ring ready 12 modules 255 x [0 0 21], 24 writes", "panel: ring ready 12 modules 255 x [20 0 0], 24 writes", "panel: ring ready 11 modules 255 x [0 0 20], 24 writes", "panel: ring waiting 12 modules 255 x [0 0 20], 24 writes"):
                self.assertEqual(verdict([ready, release(chip)], chip=chip), "waiting", ready)

    def test_a_partial_release_is_not_released(self):
        for chip in CHIPS:
            other = INITIAL[chip].split(" x ")[0].split(" ", 2)[2]
            for line in (
                f"panel: ring released 11 modules {other} x [0 0 0], 24 writes",
                f"panel: ring released 6 modules {other} x [0 0 0], 6 modules {other} x [0 0 0], 24 writes",
                f"panel: ring released 11 modules {other} x [0 0 0], 1 modules 255 x [7 7 7], 24 writes",
                f"panel: ring released 11 modules {other} x [0 0 0], 1 modules 0 x [0 0 20], 24 writes",
                f"panel: ring released 1 modules 255 x [0 0 20], 11 modules {other} x [0 0 0], 24 writes",
                "panel: ring released 12 modules 255 x [0 0 20], 24 writes",
                f"panel: ring released 13 modules {other} x [0 0 0], 24 writes",
            ):
                self.assertEqual(verdict([READY, line], chip=chip), "waiting", line)

    def test_a_lit_release_is_not_released(self):
        for chip in CHIPS:
            for text in ("0 x [0 0 20]", "255 x [0 0 20]", "255 x [7 7 7]", "0 x [0 0 1]", "255 x [1 0 0]", "255 x [0 1 0]", "128 x [0 0 0]", "254 x [0 0 0]", "256 x [0 0 0]"):
                if text == INITIAL[chip].split(" ", 2)[2]:
                    continue
                self.assertEqual(verdict([READY, f"panel: ring released 12 modules {text}, 24 writes"], chip=chip), "waiting", text)

    def test_the_state_of_the_other_chip_is_not_released(self):
        self.assertEqual(verdict([READY, release("is31fl3246")], chip="lp5036"), "waiting")
        self.assertEqual(verdict([READY, release("lp5036")], chip="is31fl3246"), "waiting")

    def test_an_invalid_release_after_a_valid_one_is_not_released(self):
        for chip in CHIPS:
            self.assertEqual(verdict([READY, release(chip), "panel: ring released"], chip=chip), "waiting")
            self.assertEqual(verdict([READY, release(chip), release(chip, 0)], chip=chip), "waiting")

    def test_a_valid_release_after_an_invalid_one_is_released(self):
        for chip in CHIPS:
            self.assertEqual(verdict([READY, "panel: ring released", release(chip)], chip=chip), "released")

    def test_an_unknown_chip_is_refused(self):
        with self.assertRaises(KeyError):
            verdict([READY, release("lp5036")], chip="is31fl3236")
        with self.assertRaises(KeyError):
            verdict([READY, release("lp5036")], chip=None)

    def test_the_line_of_the_agent_may_end_with_a_newline_only(self):
        for chip in CHIPS:
            self.assertEqual(ring_release.verdict([READY + "\n", release(chip) + "\n"], 0, READY_TEXT, chip), "released")
            self.assertEqual(ring_release.verdict([READY + "\n", release(chip) + "\r\n"], 0, READY_TEXT, chip), "released")
            self.assertEqual(ring_release.verdict([READY + "\n", " " + release(chip) + "\n"], 0, READY_TEXT, chip), "waiting")

    def test_the_failures_never_count_as_a_release(self):
        for chip in CHIPS:
            for failure in FAILURES:
                self.assertEqual(verdict([READY, failure], chip=chip), "failed")

    def test_a_malformed_mention_after_the_release_is_not_released(self):
        for chip in CHIPS:
            for line in MALFORMED:
                self.assertNotEqual(verdict([READY, release(chip), line], chip=chip), "released", line)
                self.assertEqual(state([READY, release(chip), line], chip=chip), "lit", line)
                self.assertEqual(verdict([READY, line, release(chip)], chip=chip), "released", line)


class Baseline(unittest.TestCase):
    def test_an_untouched_ring_releases_to_the_default_of_the_chip(self):
        for chip in CHIPS:
            self.assertEqual(ring(chip).baseline, INITIAL[chip].rsplit(" x ", 1)[0] + " x [0 0 0]")
            self.assertEqual(verdict([READY, release(chip)], chip=chip), "released")

    def test_the_default_brightness_is_zero_for_lp5036_and_255_for_is31fl3246(self):
        self.assertEqual(ring("lp5036").baseline, "12 modules 0 x [0 0 0]")
        self.assertEqual(ring("is31fl3246").baseline, "12 modules 255 x [0 0 0]")

    def test_take_and_give_of_module_five_make_lp5036_release_in_three_groups(self):
        for commands in (("panel take 5", "panel give 5"), ("panel take 5",), ("panel give 5",)):
            model = ring("lp5036", *commands)
            self.assertEqual(model.baseline, TAKEN_FIVE["lp5036"])
            self.assertTrue(model.is_release(release("lp5036", state=TAKEN_FIVE["lp5036"])))
            self.assertFalse(model.is_release(release("lp5036")))
            self.assertEqual(verdict([READY, release("lp5036", state=TAKEN_FIVE["lp5036"])], 0, "lp5036", *commands), "released")
            self.assertEqual(verdict([READY, release("lp5036")], 0, "lp5036", *commands), "waiting")

    def test_the_exact_line_of_a_taken_module_five_is_five_one_six_and_24_writes(self):
        line = "panel: ring released 5 modules 0 x [0 0 0], 1 modules 255 x [0 0 0], 6 modules 0 x [0 0 0], 24 writes"
        self.assertTrue(ring("lp5036", "panel take 5", "panel give 5").is_release(line))
        self.assertEqual(state([READY, line], 0, "lp5036", "panel take 5", "panel give 5"), "released")

    def test_the_take_changes_nothing_for_is31fl3246(self):
        model = ring("is31fl3246", "panel take 5", "panel give 5")
        self.assertEqual(model.baseline, TAKEN_FIVE["is31fl3246"])
        self.assertEqual(verdict([READY, release("is31fl3246")], 0, "is31fl3246", "panel take 5", "panel give 5"), "released")

    def test_the_groups_follow_the_modules_that_were_taken(self):
        cases = {
            (0,): "1 modules 255 x [0 0 0], 11 modules 0 x [0 0 0]",
            (11,): "11 modules 0 x [0 0 0], 1 modules 255 x [0 0 0]",
            (3, 4): "3 modules 0 x [0 0 0], 2 modules 255 x [0 0 0], 7 modules 0 x [0 0 0]",
            (2, 9): "2 modules 0 x [0 0 0], 1 modules 255 x [0 0 0], 6 modules 0 x [0 0 0], 1 modules 255 x [0 0 0], 2 modules 0 x [0 0 0]",
            (0, 11): "1 modules 255 x [0 0 0], 10 modules 0 x [0 0 0], 1 modules 255 x [0 0 0]",
            tuple(range(12)): "12 modules 255 x [0 0 0]",
        }
        for modules, text in cases.items():
            model = ring("lp5036", *(f"panel take {i}" for i in modules))
            self.assertEqual(model.baseline, text, modules)
            self.assertTrue(model.is_release(f"panel: ring released {text}, 1 writes"), modules)

    def test_only_the_taken_modules_change_the_baseline(self):
        for command in ("panel fail 5 1", "panel press 0", "panel slow 10", "panel status", "stop", "", "panel take", "panel take x", "panel give -1", "panel take 5 6", "panel take 5x", "panel  take 5", "panels take 5"):
            self.assertEqual(ring("lp5036", command).baseline, INITIAL["lp5036"].rsplit(" x ", 1)[0] + " x [0 0 0]", command)

    def test_a_module_outside_the_ring_is_refused(self):
        for command in ("panel take 12", "panel give 99"):
            with self.assertRaises(ValueError):
                ring("lp5036", command)

    def test_the_baseline_grows_with_every_action_only(self):
        model = ring("lp5036")
        self.assertEqual(model.baseline, "12 modules 0 x [0 0 0]")
        self.assertEqual(state([READY, release("lp5036")], 0, "lp5036"), "released")
        model.act("panel take 5")
        self.assertEqual(model.baseline, TAKEN_FIVE["lp5036"])
        model.act("panel give 5")
        self.assertEqual(model.baseline, TAKEN_FIVE["lp5036"])

    def test_the_default_baseline_is_not_the_release_once_the_module_was_taken(self):
        model = ring("lp5036", "panel take 5", "panel give 5")
        self.assertEqual(model.state(newlines([READY, release("lp5036")]), 0), "lit")
        self.assertEqual(model.state(newlines([READY, release("lp5036", state=TAKEN_FIVE["lp5036"])]), 0), "released")

    def test_a_module_that_was_not_taken_does_not_release_at_255(self):
        model = ring("lp5036", "panel take 5")
        for line in (
            release("lp5036", state="5 modules 0 x [0 0 0], 1 modules 255 x [0 0 0], 6 modules 0 x [0 0 0]").replace("5 modules", "4 modules", 1),
            release("lp5036", state="4 modules 0 x [0 0 0], 1 modules 255 x [0 0 0], 7 modules 0 x [0 0 0]"),
            release("lp5036", state="6 modules 0 x [0 0 0], 1 modules 255 x [0 0 0], 5 modules 0 x [0 0 0]"),
            release("lp5036", state="5 modules 0 x [0 0 0], 1 modules 255 x [7 7 7], 6 modules 0 x [0 0 0]"),
            release("lp5036", state="5 modules 0 x [0 0 0], 1 modules 255 x [0 0 1], 6 modules 0 x [0 0 0]"),
            release("lp5036", state="5 modules 0 x [0 0 0], 1 modules 254 x [0 0 0], 6 modules 0 x [0 0 0]"),
            release("lp5036", state="5 modules 0 x [0 0 0], 1 modules 255 x [0 0 0], 5 modules 0 x [0 0 0]"),
            release("lp5036", state="5 modules 0 x [0 0 0], 7 modules 255 x [0 0 0]"),
            release("lp5036", state="5 modules 0 x [0 0 0] 1 modules 255 x [0 0 0], 6 modules 0 x [0 0 0]"),
            release("lp5036", state="5 modules 0 x [0 0 0],1 modules 255 x [0 0 0],6 modules 0 x [0 0 0]"),
        ):
            self.assertFalse(model.is_release(line), line)
            self.assertEqual(model.verdict(newlines([READY, line]), 0, READY_TEXT), "waiting", line)

    def test_the_writes_of_the_taken_release_must_be_positive_ascii(self):
        model = ring("lp5036", "panel take 5", "panel give 5")
        for writes in ("0", "00", "01", "-1", "+1", "1.5", "", "٢٤", "２４"):
            self.assertFalse(model.is_release(release("lp5036", writes, TAKEN_FIVE["lp5036"])), writes)
        for writes in ("1", "24", "100"):
            self.assertTrue(model.is_release(release("lp5036", writes, TAKEN_FIVE["lp5036"])), writes)

    def test_the_release_ends_with_the_line_end_only(self):
        for chip in CHIPS:
            model = ring(chip)
            exact = release(chip)
            for line in (exact, exact + "\n", exact + "\r\n"):
                self.assertTrue(model.is_release(line), repr(line))
                self.assertEqual(model.kind(line), "release", repr(line))
            for line in (" " + exact, "\t" + exact, "\n" + exact, exact + " ", exact + "\t", exact + " \n", exact + "\r\n ", " " + exact + "\n", " " + exact, exact + " ", exact + "\x0b", exact + "\x0c"):
                self.assertFalse(model.is_release(line), repr(line))
                self.assertEqual(model.kind(line), "unsafe", repr(line))
                self.assertEqual(model.state([READY + "\n", line], 0), "lit", repr(line))

    def test_is_release_agrees_with_the_classification_and_the_verdict(self):
        for chip in CHIPS:
            model = ring(chip, "panel take 5")
            for line in (release(chip), release(chip, state=TAKEN_FIVE[chip]), release(chip, 0), " " + release(chip), release(chip) + " ", release(chip) + "\r\n", READY, *FAILURES, *MALFORMED):
                for text in (line, line + "\n"):
                    exact = model.is_release(text)
                    self.assertEqual(exact, model.kind(text) == "release", repr(text))
                    self.assertEqual(exact, model.verdict([READY + "\n", text], 0, READY_TEXT) == "released", repr(text))

    def test_no_panel_has_no_baseline(self):
        model = ring(None)
        with self.assertRaises(KeyError):
            model.baseline
        with self.assertRaises(KeyError):
            model.is_release(release("lp5036"))
        with self.assertRaises(ValueError):
            model.act("panel take 5")
        model.act("panel fail 5 1")

    def test_an_unknown_chip_is_refused(self):
        for chip in ("is31fl3236", "", "LP5036"):
            with self.assertRaises(KeyError):
                ring_release.Ring(chip)


class DefaultApi(unittest.TestCase):
    def test_a_release_of_the_chip_is_one(self):
        for chip in CHIPS:
            self.assertTrue(ring_release.is_release(release(chip), chip))
            self.assertTrue(ring_release.is_release(release(chip) + "\n", chip))
            self.assertTrue(ring_release.is_release(release(chip) + "\r\n", chip))

    def test_everything_else_is_not(self):
        for chip in CHIPS:
            for line in (
                "panel: ring released",
                release(chip, 0),
                release(chip) + " extra",
                READY,
                "panel: ring not released, i2c",
                "panel: ring released 11 modules " + INITIAL[chip].split(" ", 2)[2] + ", 24 writes",
                " " + release(chip),
                release(chip) + " ",
                "\t" + release(chip) + "\n",
                "",
            ):
                self.assertFalse(ring_release.is_release(line, chip), line)
        self.assertFalse(ring_release.is_release(release("lp5036"), "is31fl3246"))
        self.assertFalse(ring_release.is_release(release("is31fl3246"), "lp5036"))

    def test_the_default_release_is_the_untaken_baseline_of_the_chip(self):
        self.assertTrue(ring_release.is_release(release("lp5036"), "lp5036"))
        self.assertFalse(ring_release.is_release(release("lp5036", state=TAKEN_FIVE["lp5036"]), "lp5036"))
        self.assertTrue(ring_release.is_release(release("is31fl3246", state=TAKEN_FIVE["is31fl3246"]), "is31fl3246"))

    def test_the_default_release_of_an_unknown_chip_is_refused(self):
        for chip in (None, "is31fl3236"):
            with self.assertRaises(KeyError):
                ring_release.is_release(release("lp5036"), chip)

    def test_the_released_line_is_the_pattern_of_the_default_release(self):
        for chip in CHIPS:
            self.assertIsNotNone(ring_release.released_line(chip).fullmatch(release(chip)))
            self.assertIsNone(ring_release.released_line(chip).fullmatch(release(chip, 0)))

    def test_the_module_functions_follow_the_model(self):
        for chip in CHIPS:
            lines = newlines([READY, release(chip)])
            self.assertEqual(ring_release.verdict(lines, 0, READY_TEXT, chip), "released")
            self.assertTrue(ring_release.unlit(lines, 0, chip))
            lines = newlines([READY])
            self.assertEqual(ring_release.verdict(lines, 0, READY_TEXT, chip), "waiting")
            self.assertFalse(ring_release.unlit(lines, 0, chip))


class State(unittest.TestCase):
    def test_no_ring_line_is_dark(self):
        for chip in CHIPS:
            self.assertEqual(state([], chip=chip), "dark")
            self.assertEqual(state(["voice: run 5 idle"], chip=chip), "dark")
            self.assertEqual(state([release(chip)], 1, chip), "dark")

    def test_lines_that_are_not_about_the_ring_are_ignored(self):
        for line in (
            "voice: run 5 streaming",
            "panel: signalling verified, a new request may start a run",
            "panel: signalling faulty, no run until it is verified",
            "panel: lit, volume 20, switch 0, voice mute off idle, control ready, ring problem none, wake yes, peak 3",
            "ring owner: disconnected, attempts=1, dark=12/12, writes=24",
            "panel: input open",
            "ring failed, Assist suspended",
        ):
            for chip in CHIPS:
                self.assertEqual(state([line], chip=chip), "dark", line)

    def test_a_ring_that_was_never_lit_and_was_released_is_dark_not_released(self):
        for chip in CHIPS:
            self.assertEqual(state([release(chip)], chip=chip), "dark")
            self.assertEqual(state([release(chip), release(chip)], chip=chip), "dark")

    def test_a_ring_that_was_lit_and_released_is_released(self):
        for chip in CHIPS:
            self.assertEqual(state([READY, release(chip)], chip=chip), "released")
            for name in SCENES:
                self.assertEqual(state([scene(name), release(chip)], chip=chip), "released", name)

    def test_every_scene_lights_the_ring(self):
        for chip in CHIPS:
            for name in SCENES:
                self.assertEqual(state([scene(name)], chip=chip), "lit", name)
                self.assertEqual(state([release(chip), scene(name)], chip=chip), "lit", name)
                self.assertEqual(state([READY, release(chip), scene(name)], chip=chip), "lit", name)

    def test_a_failure_may_have_lit_part_of_the_ring_until_the_exact_release(self):
        for chip in CHIPS:
            for failure in FAILURES:
                self.assertEqual(state([failure], chip=chip), "lit", failure)
                self.assertEqual(state([failure, failure], chip=chip), "lit", failure)
                self.assertEqual(state([failure, release(chip)], chip=chip), "released", failure)
                self.assertEqual(state([failure, failure, release(chip)], chip=chip), "released", failure)
                self.assertEqual(state([failure, release(chip, 0)], chip=chip), "lit", failure)
                self.assertEqual(state([failure, release(chip, state="12 modules 128 x [0 0 0]")], chip=chip), "lit", failure)

    def test_a_ready_line_followed_by_a_failure_is_not_a_proof(self):
        for chip in CHIPS:
            for failure in FAILURES:
                self.assertEqual(state([READY, failure], chip=chip), "lit", failure)
                self.assertEqual(state([READY, failure, failure], chip=chip), "lit", failure)
                self.assertEqual(state([READY, "voice: run 5 idle", failure], chip=chip), "lit", failure)
                self.assertEqual(state([scene("waiting"), failure], chip=chip), "lit", failure)

    def test_a_release_after_the_failure_is_the_proof(self):
        for chip in CHIPS:
            for failure in FAILURES:
                self.assertEqual(state([READY, failure, release(chip)], chip=chip), "released", failure)

    def test_a_failure_after_the_release_lights_the_ring_again(self):
        for chip in CHIPS:
            for failure in FAILURES:
                self.assertEqual(state([READY, release(chip), failure], chip=chip), "lit", failure)
                self.assertEqual(state([release(chip), failure], chip=chip), "lit", failure)
                self.assertEqual(state([READY, release(chip), failure, release(chip)], chip=chip), "released", failure)
                self.assertEqual(state([failure, release(chip), failure], chip=chip), "lit", failure)
                self.assertEqual(state([failure, release(chip), failure, release(chip)], chip=chip), "released", failure)

    def test_a_failed_release_is_not_dark(self):
        for chip in CHIPS:
            self.assertEqual(state([READY, release(chip), "panel: ring not released, i2c"], chip=chip), "lit")
            self.assertEqual(state(["panel: ring not released, i2c"], chip=chip), "lit")
            self.assertEqual(state([READY, "panel: ring not released, i2c", release(chip)], chip=chip), "released")

    def test_a_ring_not_confirmed_in_time_is_not_dark(self):
        for chip in CHIPS:
            self.assertEqual(state(["panel: ring not confirmed in time"], chip=chip), "lit")
            self.assertEqual(state(["panel: ring not confirmed in time", release(chip)], chip=chip), "released")

    def test_every_malformed_line_is_not_dark(self):
        for chip in CHIPS:
            for line in MALFORMED:
                self.assertEqual(state([line], chip=chip), "lit", line)
                self.assertEqual(state([release(chip), line], chip=chip), "lit", line)
                self.assertEqual(state([READY, release(chip), line], chip=chip), "lit", line)
                self.assertEqual(state([line, release(chip)], chip=chip), "released", line)

    def test_a_malformed_failure_is_unsafe_not_a_failure(self):
        for chip in CHIPS:
            for failure in FAILURES:
                self.assertEqual(ring(chip).kind(failure), "failure", failure)
                self.assertEqual(ring(chip).kind(failure + "\r\n"), "failure", failure)
            for line in ("panel: ring not written", "panel: ring not verified", "panel: ring not writtenx, i2c", "panel: ring not written, "):
                self.assertEqual(ring(chip).kind(line), "unsafe", line)
                self.assertEqual(state([line], chip=chip), "lit", line)
                self.assertEqual(state([line, release(chip)], chip=chip), "released", line)

    def test_a_release_with_trailing_text_is_not_a_release(self):
        for chip in CHIPS:
            for line in (release(chip) + " ", release(chip) + "\t", release(chip) + " extra", " " + release(chip), "\t" + release(chip), release(chip) + ",", release(chip, 0)):
                self.assertEqual(state([READY, line], chip=chip), "lit", repr(line))

    def test_a_release_may_end_with_the_line_end_only(self):
        for chip in CHIPS:
            self.assertEqual(ring(chip).state([READY + "\n", release(chip) + "\n"], 0), "released")
            self.assertEqual(ring(chip).state([READY + "\r\n", release(chip) + "\r\n"], 0), "released")
            self.assertEqual(ring(chip).state([READY, release(chip)], 0), "released")

    def test_an_invalid_release_is_not_dark(self):
        for chip in CHIPS:
            other = INITIAL[chip].split(" ", 2)[2]
            for line in (
                "panel: ring released",
                release(chip, 0),
                release(chip, "٢٤"),
                f"panel: ring released 11 modules {other}, 24 writes",
                f"panel: ring released 11 modules {other}, 1 modules 255 x [7 7 7], 24 writes",
                "panel: ring released 12 modules 255 x [0 0 20], 24 writes",
                "panel: ring released 12 modules 255 x [0 0 1], 24 writes",
            ):
                self.assertEqual(state([release(chip), line], chip=chip), "lit", line)
                self.assertEqual(state([line], chip=chip), "lit", line)
        self.assertEqual(state([release("is31fl3246")], chip="lp5036"), "lit")
        self.assertEqual(state([release("lp5036")], chip="is31fl3246"), "lit")

    def test_a_valid_release_after_an_invalid_one_is_released(self):
        for chip in CHIPS:
            self.assertEqual(state([READY, release(chip, 0), release(chip)], chip=chip), "released")
            self.assertEqual(state([release(chip, 0), release(chip)], chip=chip), "released")

    def test_the_window_starts_at_the_mark(self):
        for chip in CHIPS:
            lines = [READY, release(chip), "voice: x", READY]
            self.assertEqual(state(lines, 0, chip), "lit")
            self.assertEqual(state(lines, 1, chip), "lit")
            self.assertEqual(state(lines, 3, chip), "lit")
            self.assertEqual(state(lines, 4, chip), "dark")
            self.assertEqual(state(lines, 40, chip), "dark")
            self.assertEqual(state([READY, release(chip)], 1, chip), "dark")
            self.assertEqual(state([READY, release(chip)], 0, chip), "released")

    def test_the_window_ends_at_the_limit(self):
        for chip in CHIPS:
            lines = [READY, release(chip), READY]
            self.assertEqual(state(lines, 0, chip, until=2), "released")
            self.assertEqual(state(lines, 0, chip, until=1), "lit")
            self.assertEqual(state(lines, 0, chip, until=0), "dark")
            self.assertEqual(state(lines, 2, chip, until=2), "dark")

    def test_a_failure_is_judged_inside_the_window_only(self):
        for chip in CHIPS:
            for failure in FAILURES:
                lines = [failure, release(chip), failure]
                self.assertEqual(state(lines, 0, chip), "lit", failure)
                self.assertEqual(state(lines, 1, chip), "lit", failure)
                self.assertEqual(state(lines, 3, chip), "dark", failure)
                self.assertEqual(state(lines[:2], 0, chip), "released", failure)
                self.assertEqual(state(lines[:2], 1, chip), "dark", failure)
                self.assertEqual(state(lines, 0, chip, until=1), "lit", failure)
                self.assertEqual(state(lines, 0, chip, until=2), "released", failure)
                self.assertEqual(state(lines, 2, chip, until=2), "dark", failure)

    def test_no_panel_leaves_every_ring_line_unsafe(self):
        model = ring(None)
        lines = (READY, scene("waiting"), release("lp5036"), release("is31fl3246"), *FAILURES, "panel: ring not released, i2c", "panel: ring not confirmed in time", *MALFORMED)
        for line in lines:
            for ending in ("", "\n", "\r\n"):
                self.assertEqual(model.kind(line + ending), "unsafe", repr(line + ending))
            self.assertEqual(model.state(newlines([line]), 0), "lit", line)
            self.assertEqual(model.state(newlines([line, release("lp5036")]), 0), "lit", line)
            self.assertEqual(model.state(newlines([release("is31fl3246"), line]), 0), "lit", line)
            self.assertEqual(model.scenes(newlines([line]), 0), [], line)
            self.assertFalse(model.recovered(newlines([line]), 0, 0, 1), line)
        for failure in FAILURES:
            self.assertEqual(model.state(newlines([failure, release("lp5036")]), 0), "lit", failure)
        self.assertEqual(model.state(newlines(["voice: x", VERIFIED]), 0), "dark")

    def test_the_taken_module_changes_the_proof(self):
        taken = release("lp5036", state=TAKEN_FIVE["lp5036"])
        self.assertEqual(state([READY, release("lp5036")], 0, "lp5036", "panel take 5", "panel give 5"), "lit")
        self.assertEqual(state([READY, taken], 0, "lp5036", "panel take 5", "panel give 5"), "released")
        self.assertEqual(state([READY, taken], 0, "lp5036"), "lit")
        self.assertEqual(state([READY, release("lp5036")], 0, "lp5036"), "released")
        self.assertEqual(state([READY, release("is31fl3246")], 0, "is31fl3246", "panel take 5", "panel give 5"), "released")

    def test_a_ring_that_was_lit_before_the_mark_is_not_dark_without_a_release_after_it(self):
        for chip in CHIPS:
            self.assertEqual(state([READY, "voice: x"], 0, chip), "lit")
            self.assertEqual(state([READY, "voice: x"], 1, chip), "dark")

    def test_the_unlit_flag_is_true_unless_the_ring_may_be_lit(self):
        for chip in CHIPS:
            for lines, unlit in (
                ([], True),
                ([release(chip)], True),
                ([READY, release(chip)], True),
                ([READY], False),
                ([READY, FAILURES[0]], False),
                ([READY, FAILURES[1]], False),
                ([FAILURES[0]], False),
                ([FAILURES[1]], False),
                ([FAILURES[0], release(chip)], True),
                ([release(chip), FAILURES[1]], False),
                ([FAILURES[1], release(chip)], True),
                (["panel: ring"], False),
            ):
                self.assertEqual(ring(chip).unlit(newlines(lines), 0), unlit, lines)
                self.assertEqual(ring_release.unlit(newlines(lines), 0, chip), unlit, lines)


class Untouched(unittest.TestCase):
    def test_nothing_may_light_the_ring_even_for_a_moment(self):
        for chip in CHIPS:
            for name in SCENES:
                self.assertNotEqual(state([scene(name), release(chip)], chip=chip), "dark", name)
            self.assertNotEqual(state([READY, release(chip)], chip=chip), "dark")
            self.assertNotEqual(state([READY, FAILURES[0]], chip=chip), "dark")
            for failure in FAILURES:
                self.assertNotEqual(state([failure], chip=chip), "dark", failure)
                self.assertNotEqual(state([failure, release(chip)], chip=chip), "dark", failure)
                self.assertNotEqual(state([release(chip), failure], chip=chip), "dark", failure)
                self.assertNotEqual(state([release(chip), failure, release(chip)], chip=chip), "dark", failure)

    def test_a_release_of_an_earlier_run_does_not_light_the_ring(self):
        for chip in CHIPS:
            self.assertEqual(state([release(chip)], chip=chip), "dark")
            self.assertEqual(state([release(chip), release(chip)], chip=chip), "dark")

    def test_a_mark_after_the_earlier_run_leaves_nothing_in_the_window(self):
        for chip in CHIPS:
            lines = [READY, release(chip), "voice: run 5 idle"]
            self.assertEqual(state(lines, 0, chip), "released")
            self.assertEqual(state(lines, 2, chip), "dark")

    def test_a_late_ready_line_after_the_mark_is_caught(self):
        for chip in CHIPS:
            self.assertEqual(state([READY, release(chip), "voice: run 5 idle", READY], 2, chip), "lit")
            self.assertEqual(state([READY, release(chip), "voice: run 5 idle", READY, release(chip)], 2, chip), "released")


class Scenes(unittest.TestCase):
    def test_only_the_lit_scenes_are_scenes(self):
        for chip in CHIPS:
            lines = newlines(["voice: x", READY, release(chip), scene("waiting"), FAILURES[0], scene("volume"), scene("idle"), "panel: ring ready"])
            self.assertEqual(ring(chip).scenes(lines, 0), [1, 3, 5, 6])
            self.assertEqual(ring(chip).scenes(lines, 4), [5, 6])
            self.assertEqual(ring(chip).scenes(lines, 7), [])
            self.assertEqual(ring(chip).scenes(lines, 0, 3), [1])

    def test_a_ring_without_scenes_has_none(self):
        for chip in CHIPS:
            self.assertEqual(ring(chip).scenes(newlines([release(chip), FAILURES[0], FAILURES[1], "panel: ring not released, i2c"]), 0), [])

    def test_no_panel_has_no_scene_either(self):
        self.assertEqual(ring(None).scenes(newlines([READY]), 0), [])
        self.assertEqual(ring(None).state(newlines([READY]), 0), "lit")


class Failure(unittest.TestCase):
    def test_the_first_failure_after_the_mark_is_found_by_its_index(self):
        for chip in CHIPS:
            lines = newlines(["voice: x", FAILURES[0], release(chip), FAILURES[1]])
            self.assertEqual(ring(chip).failure(lines, 0), 1)
            self.assertEqual(ring(chip).failure(lines, 2), 3)
            self.assertIsNone(ring(chip).failure(lines, 4))
            self.assertEqual(ring(chip).failure(lines, 0, 1), None)

    def test_every_fault_of_the_ring_is_a_failure(self):
        for text in (
            "panel: ring not written, i2c",
            "panel: ring not verified, too slow",
            "panel: ring not released, i2c",
            "panel: ring not confirmed in time",
        ):
            self.assertEqual(ring("lp5036").failure([text + "\n"], 0), 0, text)

    def test_other_lines_are_not_failures(self):
        for chip in CHIPS:
            for line in (READY, release(chip), "voice: x", "panel: signalling faulty, no run until it is verified", "panel: ring not written", "panel: ring not written,", "panel: ring not  written, i2c", " panel: ring not written, i2c", "panel: ring not confirmed in time x"):
                self.assertIsNone(ring(chip).failure([line + "\n"], 0), line)


class Timeline(unittest.TestCase):
    def test_the_ring_that_fails_a_write_and_recovers_is_released_at_the_baseline(self):
        model = ring("lp5036", "panel fail 5 1")
        lines = newlines(["voice: run 5 starting", "panel: ring not written, i2c", release("lp5036"), "panel: signalling verified, a new request may start a run"])
        self.assertEqual(model.failure(lines, 0), 1)
        self.assertEqual(model.scenes(lines, 0), [])
        self.assertEqual(model.state(lines, 0), "released")
        self.assertTrue(model.recovered(lines, 0, 2, 3))

    def test_the_ring_that_is_taken_is_released_at_the_adopted_baseline_after_the_give(self):
        for chip in CHIPS:
            model = ring(chip, "panel take 5")
            held = [
                "voice: run 5 starting",
                "panel: ring not written, module in use",
                release(chip, state="5 modules 0 x [0 0 0], 1 modules 255 x [7 7 7], 6 modules 0 x [0 0 0]"),
            ]
            self.assertEqual(model.state(newlines(held), 0), "lit")
            model.act("panel give 5")
            recovered = [*held, release(chip, state=TAKEN_FIVE[chip]), "panel: signalling verified, a new request may start a run"]
            self.assertEqual(model.failure(newlines(recovered), 0), 1)
            self.assertEqual(model.scenes(newlines(recovered), 0), [])
            self.assertEqual(model.state(newlines(recovered), 0), "released")
            self.assertEqual(model.state(newlines(recovered), 3), "dark")

    def test_the_recovery_without_a_release_of_the_adopted_baseline_is_not_proven(self):
        model = ring("lp5036", "panel take 5", "panel give 5")
        lines = newlines(["panel: ring not written, module in use", release("lp5036"), "panel: signalling verified, a new request may start a run"])
        self.assertEqual(model.state(lines, 0), "lit")

    def test_the_baseline_stays_adopted_for_every_later_release_of_the_run(self):
        model = ring("lp5036", "panel fail 5 1", "panel take 5", "panel give 5")
        for lines in ([READY, release("lp5036", state=TAKEN_FIVE["lp5036"])], [scene("waiting"), release("lp5036", state=TAKEN_FIVE["lp5036"], writes=12)]):
            self.assertEqual(model.state(newlines(lines), 0), "released")
            self.assertEqual(model.verdict(newlines([READY, *lines[1:]]), 0, READY_TEXT), "released")

    def test_the_stalled_host_without_a_panel_has_no_ring_line(self):
        model = ring(None)
        self.assertEqual(model.state(newlines(["voice: run 5 requested", "input: started at frame 5"]), 0), "dark")
        for line in (READY, release("lp5036"), release("is31fl3246"), *FAILURES, *MALFORMED):
            self.assertEqual(model.state(newlines([line]), 0), "lit", line)
            self.assertEqual(model.state(newlines([READY, release("lp5036")]), 0), "lit")
            self.assertFalse(model.unlit(newlines([line]), 0), line)


class Recovery(unittest.TestCase):
    def cases(self):
        for chip in CHIPS:
            for take in (False, True):
                yield chip, take, *captured(chip, take)

    def test_the_exact_release_between_the_failure_and_the_first_verified_proves_both_cases(self):
        for chip, take, model, head, anchor, exact in self.cases():
            self.assertTrue(recovered(model, [*head, exact, VERIFIED], anchor), (chip, take))
            self.assertTrue(recovered(model, [*head, "voice: run 25 idle", exact, "voice: x", VERIFIED, "voice: y"], anchor), (chip, take))
            self.assertTrue(recovered(model, [*head, "panel: ring released", exact, VERIFIED], anchor), (chip, take))

    def test_deleting_the_release_from_the_captured_window_leaves_no_proof(self):
        for chip, take, model, head, anchor, exact in self.cases():
            window = [*head, "voice: run 25 idle", exact, VERIFIED]
            self.assertTrue(recovered(model, window, anchor), (chip, take))
            self.assertFalse(recovered(model, [line for line in window if line != exact], anchor), (chip, take))
            self.assertFalse(model.recovered([], 0, 0, 1))

    def test_a_release_of_another_baseline_is_no_proof(self):
        for chip, take, model, head, anchor, exact in self.cases():
            other = next(name for name in CHIPS if name != chip)
            for line in (
                release(chip, 24, "12 modules 128 x [0 0 0]"),
                release(chip, 24, "11 modules 0 x [0 0 0]"),
                release(chip, 24, "12 modules 255 x [0 0 20]"),
                release(chip, 24, "5 modules 0 x [0 0 0], 1 modules 255 x [7 7 7], 6 modules 0 x [0 0 0]"),
                exact.replace(", 24 writes", ", 0 writes"),
                release(other),
            ):
                self.assertFalse(recovered(model, [*head, line, VERIFIED], anchor), (chip, take, line))
        model, head, anchor, _ = captured("lp5036", True)
        self.assertFalse(recovered(model, [*head, release("lp5036"), VERIFIED], anchor))
        model, head, anchor, _ = captured("lp5036", False)
        self.assertFalse(recovered(model, [*head, release("lp5036", state=TAKEN_FIVE["lp5036"]), VERIFIED], anchor))

    def test_an_old_release_before_the_failure_or_the_give_is_no_proof(self):
        for chip, take, model, head, anchor, exact in self.cases():
            self.assertFalse(recovered(model, [head[0], exact, *head[1:], VERIFIED], anchor + 1), (chip, take))
            self.assertFalse(recovered(model, [*head, exact, VERIFIED], len(head) + 1), (chip, take))

    def test_a_release_after_the_first_verified_signalling_is_no_proof(self):
        for chip, take, model, head, anchor, exact in self.cases():
            self.assertFalse(recovered(model, [*head, VERIFIED, exact], anchor), (chip, take))
            self.assertFalse(recovered(model, [*head, exact, VERIFIED, exact], anchor), (chip, take))

    def test_a_scene_is_no_proof(self):
        for chip, take, model, head, anchor, exact in self.cases():
            for name in SCENES:
                for lines in ([*head, scene(name), exact, VERIFIED], [*head, exact, scene(name), VERIFIED], [*head, exact, VERIFIED, scene(name)]):
                    self.assertFalse(recovered(model, lines, anchor), (chip, take, name))

    def test_a_late_ring_mention_that_is_not_the_release_is_no_proof(self):
        for chip, take, model, head, anchor, exact in self.cases():
            for line in (*MALFORMED, *FAILURES, "panel: ring not released, i2c", release(chip, 24, "12 modules 128 x [0 0 0]")):
                self.assertFalse(recovered(model, [*head, exact, line, VERIFIED], anchor), line)
                self.assertFalse(recovered(model, [*head, exact, VERIFIED, line], anchor), line)

    def test_the_lines_before_the_mark_are_not_looked_at(self):
        for chip, take, model, head, anchor, exact in self.cases():
            lines = newlines([scene("waiting"), *head, exact, VERIFIED])
            self.assertTrue(model.recovered(lines, 1, anchor + 1, len(lines) - 1), (chip, take))
            self.assertFalse(model.recovered(lines, 0, anchor + 1, len(lines) - 1), (chip, take))

    def test_no_panel_proves_nothing(self):
        model = ring(None)
        for chip, take, _, head, anchor, exact in self.cases():
            self.assertFalse(recovered(model, [*head, exact, VERIFIED], anchor), (chip, take))


class Ending(unittest.TestCase):
    def mentions(self, lines, since=0, chip="lp5036", *commands, until=None):
        return ring(chip, *commands).mentions(newlines(lines), since, until)

    def ends(self, lines, since=0, chip="lp5036", *commands, until=None):
        return ring(chip, *commands).ends_released(newlines(lines), since, until)

    def later(self, chip):
        other = next(name for name in CHIPS if name != chip)
        return (
            *MALFORMED,
            *FAILURES,
            *(f"{pad}{line}" for pad in (" ", "  ", "\t") for line in (release(chip), scene("ready"))),
            scene("ready"),
            release(chip, 0),
            release(chip, 24, "12 modules 128 x [0 0 0]"),
            release(chip) + " ",
            release(chip) + " x",
            "x" + release(chip),
            release(chip).upper(),
            release(other),
        )

    def test_the_exact_release_as_the_last_mention_ends_released(self):
        for chip in CHIPS:
            self.assertTrue(self.ends([release(chip)], 0, chip), chip)
            self.assertTrue(self.ends([READY, release(chip)], 0, chip), chip)
            self.assertTrue(self.ends(["voice: run 25 starting", scene("ready"), FAILURES[0], release(chip), "voice: run 25 idle"], 0, chip), chip)
            self.assertEqual(self.mentions([READY, release(chip)], 0, chip), ["scene", "release"])

    def test_no_mention_does_not_end_released(self):
        for lines in ([], ["voice: run 25 starting", "panel: signalling verified, a new request may start a run"]):
            self.assertEqual(self.mentions(lines), [])
            self.assertFalse(self.ends(lines))

    def test_any_mention_after_the_release_ends_it_even_indented_or_malformed(self):
        for chip in CHIPS:
            for line in self.later(chip):
                with self.subTest(chip=chip, line=line):
                    found = self.mentions([release(chip), line], 0, chip)
                    self.assertEqual(found[0], "release")
                    self.assertNotEqual(found[-1], "release")
                    self.assertFalse(self.ends([release(chip), line], 0, chip))
                    self.assertFalse(self.ends([release(chip), line, "voice: run 26 idle"], 0, chip))

    def test_the_release_after_any_other_mention_ends_released(self):
        for chip in CHIPS:
            for line in self.later(chip):
                with self.subTest(chip=chip, line=line):
                    self.assertTrue(self.ends([line, release(chip)], 0, chip))

    def test_the_release_of_the_other_chip_is_no_release(self):
        for chip in CHIPS:
            other = next(name for name in CHIPS if name != chip)
            self.assertEqual(self.mentions([release(other)], 0, chip), ["unsafe"])
            self.assertFalse(self.ends([release(other)], 0, chip))

    def test_the_release_must_be_the_baseline_of_the_taken_modules(self):
        take = ("panel take 5", "panel give 5")
        taken = release("lp5036", state=TAKEN_FIVE["lp5036"])
        self.assertFalse(self.ends([release("lp5036")], 0, "lp5036", *take))
        self.assertTrue(self.ends([taken], 0, "lp5036", *take))
        self.assertFalse(self.ends([taken], 0, "lp5036"))
        self.assertTrue(self.ends([release("is31fl3246")], 0, "is31fl3246", *take))

    def test_the_end_of_the_line_may_be_a_carriage_return_and_a_newline(self):
        for chip in CHIPS:
            self.assertTrue(ring(chip).ends_released([release(chip) + "\r\n"], 0), chip)
            self.assertTrue(ring(chip).ends_released([release(chip)], 0), chip)

    def test_the_lines_before_the_mark_are_not_looked_at(self):
        lines = [scene("ready"), release("lp5036"), "voice: run 25 idle", scene("ready")]
        self.assertEqual(self.mentions(lines, 1), ["release", "scene"])
        self.assertFalse(self.ends(lines, 1))
        self.assertTrue(self.ends(lines[:2], 1))
        self.assertEqual(self.mentions(lines[:2], 2), [])
        self.assertFalse(self.ends(lines[:2], 2))

    def test_the_window_ends_at_the_limit(self):
        lines = [release("lp5036"), scene("ready")]
        self.assertTrue(self.ends(lines, 0, "lp5036", until=1))
        self.assertFalse(self.ends(lines, 0, "lp5036", until=2))
        self.assertEqual(self.mentions(lines, 0, "lp5036", until=1), ["release"])

    def test_the_first_and_the_last_mention_are_told_apart(self):
        for chip in CHIPS:
            found = self.mentions([release(chip), release(chip)], 0, chip)
            self.assertEqual((found[:1], found[-1:]), (["release"], ["release"]))
            found = self.mentions([scene("ready"), release(chip)], 0, chip)
            self.assertEqual((found[:1], found[-1:]), (["scene"], ["release"]))
            found = self.mentions([release(chip), scene("ready")], 0, chip)
            self.assertEqual((found[:1], found[-1:]), (["release"], ["scene"]))

    def test_one_release_is_the_only_mention_only_if_nothing_else_was_said(self):
        for chip in CHIPS:
            self.assertEqual(self.mentions([release(chip)], 0, chip), ["release"])
            self.assertNotEqual(self.mentions([release(chip), release(chip)], 0, chip), ["release"])
            for line in self.later(chip):
                self.assertNotEqual(self.mentions([line, release(chip)], 0, chip), ["release"], line)
                self.assertNotEqual(self.mentions([release(chip), line], 0, chip), ["release"], line)

    def test_the_module_functions_follow_the_model(self):
        for chip in CHIPS:
            for lines in ([release(chip)], [release(chip), scene("ready")], [scene("ready"), release(chip)], []):
                self.assertEqual(ring_release.mentions(newlines(lines), 0, chip), self.mentions(lines, 0, chip))
                self.assertEqual(ring_release.ends_released(newlines(lines), 0, chip), self.ends(lines, 0, chip))

    def test_an_unknown_chip_is_refused_and_no_panel_has_no_release(self):
        with self.assertRaises(KeyError):
            ring_release.ends_released([release("lp5036")], 0, "other")
        with self.assertRaises(KeyError):
            ring_release.mentions([release("lp5036")], 0, "other")
        self.assertFalse(ring_release.ends_released(newlines([release("lp5036")]), 0, None))
        self.assertEqual(ring_release.mentions(newlines([release("lp5036")]), 0, None), ["unsafe"])


class Product(unittest.TestCase):
    def test_every_combination_of_modules_is_a_unique_exact_release(self):
        for taken in itertools.chain.from_iterable(itertools.combinations(range(12), n) for n in (0, 1, 2, 12)):
            model = ring("lp5036", *(f"panel take {i}" for i in taken))
            line = f"panel: ring released {model.baseline}, 24 writes"
            self.assertTrue(model.is_release(line), taken)
            total = sum(int(group.split(" ", 1)[0]) for group in model.baseline.split(", "))
            self.assertEqual(total, 12, taken)
            for other in (ring("lp5036", *(f"panel take {i}" for i in other_taken)) for other_taken in ((), (5,), (0,), (11,), (3, 4))):
                if other.baseline != model.baseline:
                    self.assertFalse(other.is_release(line), (taken, other.adopted))


if __name__ == "__main__":
    unittest.main()

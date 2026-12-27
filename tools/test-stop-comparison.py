#!/usr/bin/env python3
import csv
import importlib.util
import io
import json
import math
import random
import tempfile
import unittest
from array import array
from contextlib import redirect_stdout
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("stop_comparison", Path(__file__).with_name("stop-comparison.py"))
tool = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(tool)

RATE = 16000
EARLY, LATE, NEVER = 0.3, 0.5, None


def word(seed):
    draw = random.Random(seed)
    silence = [0] * (RATE // 10)
    return array("h", silence + [draw.randrange(-6000, 6000) for _ in range(RATE // 2)] + silence)


def call(*argv):
    out = io.StringIO()
    with redirect_stdout(out):
        tool.main(list(argv))
    return out.getvalue()


def record(block, track, delay_for, drift=1.0):
    draw = random.Random(7)
    lead = [0] * int(2.5 * RATE)
    heard = [value * 0.5 for value in track] + [0] * RATE
    for number, trial in enumerate(block["trials"]):
        start = trial["marker_s"] - 4.5
        delay = delay_for(number, trial)
        end = trial["marker_s"] + trial["attempts"][-1][1] + 9
        if delay is not None:
            attempt, latency = delay
            end = trial["marker_s"] + trial["attempts"][attempt][1] + latency
        for index in range(round(start * RATE), round(end * RATE)):
            heard[index] += 2500 * math.sin(2 * math.pi * 620 * index / RATE)
    mixed = lead + [max(-32768, min(32767, round(value + draw.gauss(0, 12)))) for value in heard]
    if drift != 1.0:
        mixed = [mixed[min(len(mixed) - 1, int(i / drift))] for i in range(int(len(mixed) * drift))]
    return array("h", mixed)


class Statistics(unittest.TestCase):
    def test_paired_bound(self):
        low = tool.tango_bound(0, 0, 200, -1)
        self.assertAlmostEqual(low, -tool.Z ** 2 / (200 + tool.Z ** 2), places=4)
        self.assertLess(tool.tango_bound(0, 0, 20, -1), -0.05)
        self.assertLess(tool.tango_bound(2, 40, 200, 1), -0.05)
        self.assertGreater(tool.tango_bound(10, 10, 200, 1), 0)

    def test_percentile_limits_need_enough_values(self):
        self.assertIsNone(tool.p95_limits([0.1] * 50)[1])
        self.assertEqual(tool.p95_limits([0.1] * 59)[1], 0.1)

    def test_poisson(self):
        self.assertEqual(tool.poisson_limits(0)[0], 0.0)
        self.assertAlmostEqual(tool.poisson_limits(0)[1], 2.996, places=3)
        self.assertAlmostEqual(tool.poisson_limits(3)[0], 0.818, places=3)


class Plan(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.work = Path(cls.folder.name)
        words = cls.work / "words"
        words.mkdir()
        for number, name in enumerate(("a-stop", "a-alexa-stop", "b-stop", "b-alexa-stop")):
            tool.write_wav(words / f"{name}.wav", RATE, word(number))
        call("make", "--words", str(words), "--out", str(cls.work / "plan"), "--pairs", "6",
             "--sounds", "alarm", "--prepare", "8", "--seed", "3")
        cls.path = cls.work / "plan" / "plan.json"
        cls.plan, cls.identity = tool.load_plan(cls.path)

    @classmethod
    def tearDownClass(cls):
        cls.folder.cleanup()

    def test_every_pair_runs_once_on_every_arm(self):
        seen = {}
        for block in self.plan["blocks"]:
            self.assertEqual(sum(trial["control"] for trial in block["trials"]), 1)
            for trial in block["trials"]:
                if not trial["control"]:
                    seen.setdefault(trial["pair"], []).append((block["device"], block["phrase"]))
        self.assertEqual(len(seen), 6)
        for arms in seen.values():
            self.assertEqual(sorted(arms), sorted(tool.ARMS))

    def test_same_seed_gives_same_plan(self):
        call("make", "--words", str(self.work / "words"), "--out", str(self.work / "again"), "--pairs", "6",
             "--sounds", "alarm", "--prepare", "8", "--seed", "3")
        self.assertEqual((self.work / "again" / "plan.json").read_bytes(), self.path.read_bytes())
        with self.assertRaises(SystemExit):
            call("make", "--words", str(self.work / "words"), "--out", str(self.work / "again"))

    def test_read_finds_words_and_the_end_of_the_sound(self):
        block = self.plan["blocks"][0]
        _, track = tool.read_wav(self.work / "plan" / block["file"])
        wanted = {}
        for number, trial in enumerate(block["trials"]):
            wanted[number] = NEVER if trial["control"] else [(0, EARLY), (1, LATE), NEVER][number % 3]
        recording = self.work / "block.wav"
        tool.write_wav(recording, RATE, record(block, track, lambda n, t: wanted[n], drift=1.0002))
        rows = tool.read_block(self.plan, self.identity, block, recording)
        for number, row in enumerate(rows):
            if wanted[number] is None:
                self.assertEqual(row["status"], "not_stopped", row)
            else:
                attempt, latency = wanted[number]
                self.assertEqual((row["status"], row["attempt"]), ("stopped", str(attempt + 1)), row)
                self.assertAlmostEqual(float(row["latency_s"]), latency, delta=0.06)

    def test_a_stop_while_the_word_plays_is_a_stop_with_a_bounded_latency(self):
        block = self.plan["blocks"][0]
        _, track = tool.read_wav(self.work / "plan" / block["file"])
        wanted = [None if trial["control"] else (number % 2, (-0.2, 0.15)[number % 3 % 2])
                  for number, trial in enumerate(block["trials"])]
        recording = self.work / "fast.wav"
        tool.write_wav(recording, RATE, record(block, track, lambda n, t: wanted[n]))
        rows = tool.read_block(self.plan, self.identity, block, recording)
        for number, (row, trial) in enumerate(zip(rows, block["trials"])):
            if wanted[number] is None:
                self.assertEqual(row["status"], "not_stopped", row)
                continue
            attempt, latency = wanted[number]
            self.assertEqual((row["status"], row["attempt"]), ("stopped", str(attempt + 1)), row)
            start, end = trial["attempts"][attempt]
            self.assertAlmostEqual(float(row["latency_s"]), tool.REVERB, delta=0.001)
            self.assertAlmostEqual(float(row["latency_min_s"]), start - end, delta=0.001)

    def test_a_silent_recording_is_no_success(self):
        block = self.plan["blocks"][0]
        _, track = tool.read_wav(self.work / "plan" / block["file"])
        recording = self.work / "silent.wav"
        tool.write_wav(recording, RATE, track)
        rows = tool.read_block(self.plan, self.identity, block, recording)
        self.assertEqual({row["status"] for row in rows}, {"silent_before"})

    def test_missing_data_never_passes(self):
        text = tool.report(self.plan, self.identity, [], {}, None)
        self.assertNotIn(tool.GOOD, text)
        self.assertIn("not comparable", text)


def rows_for(plan, identity, ours_hits, stock_hits, latency=0.3, control_stops=False):
    rows = []
    for number, pair in enumerate(range(plan["pairs_per_sound"])):
        for device, phrase in tool.ARMS:
            hit = (ours_hits if device == "opendot" else stock_hits)(pair)
            rows.append({"plan": identity, "block": f"{device}-{phrase}", "trial": str(number), "device": device,
                         "phrase": phrase, "sound": "alarm", "distance": "1m", "level_db": "0", "voice": "a",
                         "pair": str(pair), "control": "0", "status": "stopped" if hit else "not_stopped",
                         "attempt": "1" if hit else "", "latency_s": f"{latency:.3f}" if hit else "",
                         "latency_min_s": f"{latency:.3f}" if hit else ""})
    rows.append(dict(rows[0], block="control", control="1", status="stopped" if control_stops else "not_stopped"))
    return rows


class Verdicts(unittest.TestCase):
    plan = {"sounds": ["alarm"], "pairs_per_sound": 200, "seed": 1}
    levels = {"word": 60, "opendot": {"alarm": 61}, "stock": {"alarm": 60}}

    def lines(self, rows, levels=None, false_stops=None):
        text = tool.report(self.plan, "x", rows, self.levels if levels is None else levels, false_stops)
        return [line for line in text.splitlines() if line.startswith("| alarm")]

    def test_equal_devices_pass(self):
        lines = self.lines(rows_for(self.plan, "x", lambda p: True, lambda p: True))
        self.assertEqual(len(lines), 4)
        for line in lines:
            self.assertIn(tool.GOOD, line)

    def test_a_deaf_device_is_worse(self):
        lines = self.lines(rows_for(self.plan, "x", lambda p: p % 2, lambda p: True))
        self.assertIn(tool.BAD, lines[0])

    def test_a_slow_device_is_worse(self):
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        for row in rows:
            if row["device"] == "opendot" and row["status"] == "stopped":
                row["latency_s"] = row["latency_min_s"] = "1.200"
        lines = self.lines(rows)
        self.assertIn(tool.BAD, lines[2])
        self.assertIn(tool.BAD, lines[3])

    def test_latencies_known_only_as_a_range_prove_nothing_about_the_median(self):
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        for row in rows:
            if row["status"] == "stopped":
                row["latency_min_s"] = "-0.500"
        lines = self.lines(rows)
        self.assertIn(tool.GOOD, lines[2])
        self.assertIn(tool.OPEN, lines[3])

    def test_too_few_trials_are_not_enough(self):
        rows = [row for row in rows_for(self.plan, "x", lambda p: True, lambda p: True)
                if row["control"] == "1" or int(row["pair"]) < 100]
        for line in self.lines(rows):
            self.assertIn(tool.OPEN, line)

    def test_a_sound_that_ends_on_its_own_voids_the_result(self):
        for line in self.lines(rows_for(self.plan, "x", lambda p: True, lambda p: True, control_stops=True)):
            self.assertNotIn(tool.GOOD, line)

    def test_unequal_levels_are_not_comparable(self):
        levels = {"word": 60, "opendot": {"alarm": 45}, "stock": {"alarm": 60}}
        for line in self.lines(rows_for(self.plan, "x", lambda p: True, lambda p: True), levels):
            self.assertIn("not comparable", line)

    def test_false_stops(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "stops.csv"
            with path.open("w", newline="") as stream:
                writer = csv.writer(stream)
                writer.writerow(["device", "kind", "hours", "stops"])
                writer.writerows([["opendot", "alarm-self", 10, 0], ["opendot", "alarm-speech", 6, 0],
                                  ["stock", "alarm-speech", 6, 0], ["opendot", "playback-self", 10, 0],
                                  ["opendot", "room-speech", 10, 12], ["stock", "room-speech", 10, 0]])
            found = {line.split("|")[1].strip(): line for line in tool.false_stop_lines(path)[2:]}
        self.assertIn(tool.GOOD, found["melody dismisses itself"])
        self.assertIn(tool.GOOD, found["speech without the word dismisses a ringing timer"])
        self.assertIn(tool.OPEN, found["played music or speech stops itself"])
        self.assertIn(tool.BAD, found["speech in the room stops the playback"])

    def test_rows_of_another_plan_or_twice_are_refused(self):
        rows = rows_for(self.plan, "y", lambda p: True, lambda p: True)
        with self.assertRaises(SystemExit):
            tool.report(self.plan, "x", rows, self.levels, None)
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        with self.assertRaises(SystemExit):
            tool.report(self.plan, "x", rows + rows, self.levels, None)


if __name__ == "__main__":
    unittest.main()

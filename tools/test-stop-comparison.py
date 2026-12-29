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

    def test_poisson_limits_of_many_events(self):
        def wilson_hilferty(freedom, z):
            return freedom * (1 - 2 / (9 * freedom) + z * math.sqrt(2 / (9 * freedom))) ** 3 / 2

        low, high = tool.poisson_limits(10)
        self.assertAlmostEqual(low, 5.425, places=3)
        self.assertAlmostEqual(high, 16.962, places=3)
        for events in (250, 1000, 5000):
            low, high = tool.poisson_limits(events)
            self.assertAlmostEqual(low, wilson_hilferty(2 * events, -tool.Z), delta=0.02)
            self.assertAlmostEqual(high, wilson_hilferty(2 * events + 2, tool.Z), delta=0.02)
        low, high = tool.poisson_limits(1000)
        self.assertAlmostEqual(low, 948.6, delta=0.1)
        self.assertAlmostEqual(high, 1053.6, delta=0.1)

    def test_percentile_limits_of_many_values(self):
        for count in (59, 250, 1000, 5000):
            term, total, below = 1, 0, []
            whole = 20 ** count
            for k in range(count):
                if k == 0:
                    term = 1
                else:
                    term = term * (count - k + 1) * 19 // k
                total += term
                below.append(total)
            upper = next((k for k in range(count) if 20 * below[k] >= 19 * whole), None)
            lower = next((k for k in range(count - 1, -1, -1) if 20 * below[k] <= whole), None)
            self.assertIsNotNone(upper)
            self.assertEqual(tool.p95_limits(range(count)), (lower, upper), count)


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

    def test_the_results_of_read_are_accepted_by_compare(self):
        recordings = self.work / "recordings"
        recordings.mkdir()
        misses = "alarm-0002"
        for block in self.plan["blocks"]:
            _, track = tool.read_wav(self.work / "plan" / block["file"])

            def delay(_, trial, device=block["device"]):
                missed = device == "opendot" and trial["pair"] == misses
                return None if trial["control"] or missed else (0, EARLY)

            tool.write_wav(recordings / block["file"], RATE, record(block, track, delay))
        results = self.work / "results.csv"
        call("read", "--plan", str(self.path), "--recordings", str(recordings), "--out", str(results))
        levels = self.work / "levels.json"
        levels.write_text(json.dumps(Verdicts.levels), encoding="utf-8")
        text = call("compare", "--plan", str(self.path), "--results", str(results), "--levels", str(levels))
        lines = [line for line in text.splitlines() if line.startswith("| alarm")]
        self.assertEqual(len(lines), 4)
        self.assertIn("5/6 | 6/6", lines[0])
        for line in lines:
            self.assertIn(tool.OPEN, line)
            self.assertNotIn("missing or invalid", line)

    def test_missing_data_never_passes(self):
        text = tool.report(self.plan, self.identity, [], {}, None)
        self.assertNotIn(tool.GOOD, text)
        self.assertIn("not comparable", text)


def built_plan(voices=8, pairs=200):
    draw = random.Random(1)
    cases = tool.make_cases(["alarm"], pairs, [f"v{n}" for n in range(voices)], draw)
    blocks = tool.make_blocks(cases, draw)
    for number, block in enumerate(blocks):
        block["file"] = f"block-{number + 1:04d}.wav"
    return {"sounds": ["alarm"], "pairs_per_sound": pairs, "seed": 1, "blocks": blocks}


def rows_for(plan, identity, ours_hits, stock_hits, latency=0.3, control_stops=False):
    rows = []
    for block in plan["blocks"]:
        for number, trial in enumerate(block["trials"]):
            if trial["control"]:
                hit = control_stops
            else:
                pair = int(trial["pair"].split("-")[1]) - 1
                hit = (ours_hits if block["device"] == "opendot" else stock_hits)(pair)
            rows.append({"plan": identity, "block": block["file"], "trial": str(number + 1),
                         "device": block["device"], "phrase": block["phrase"], "sound": trial["sound"],
                         "distance": trial["distance"], "level_db": str(trial["level_db"]),
                         "voice": trial["voice"], "pair": trial["pair"], "control": str(int(trial["control"])),
                         "status": "stopped" if hit else "not_stopped", "attempt": "1" if hit else "",
                         "latency_s": f"{latency:.3f}" if hit else "",
                         "latency_min_s": f"{latency:.3f}" if hit else ""})
    return rows


def voice_of(plan):
    return {int(pair.split("-")[1]) - 1: voice for pair, voice in tool.planned_pairs(plan, "alarm").items()}


def ours(rows):
    return [row for row in rows if row["device"] == "opendot" and row["control"] == "0"]


class Verdicts(unittest.TestCase):
    plan = built_plan()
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
                if row["control"] == "1" or int(row["pair"].split("-")[1]) <= 100]
        for line in self.lines(rows):
            self.assertIn(tool.OPEN, line)

    def test_a_sound_that_ends_on_its_own_voids_the_result(self):
        for line in self.lines(rows_for(self.plan, "x", lambda p: True, lambda p: True, control_stops=True)):
            self.assertNotIn(tool.GOOD, line)

    def test_unequal_levels_are_not_comparable(self):
        levels = {"word": 60, "opendot": {"alarm": 45}, "stock": {"alarm": 60}}
        for line in self.lines(rows_for(self.plan, "x", lambda p: True, lambda p: True), levels):
            self.assertIn("not comparable", line)

    def test_every_trial_without_a_word_must_be_there_and_valid(self):
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        first = next(row for row in rows if row["control"] == "1")
        unheard = [dict(row, status="silent_before") if row is first else row for row in rows]
        for changed in ([row for row in rows if row is not first], unheard,
                        [row for row in rows if row["control"] == "0"]):
            for line in self.lines(changed):
                self.assertIn(tool.OPEN, line)
                self.assertNotIn(tool.GOOD, line)

    def test_results_that_contradict_the_plan_are_refused(self):
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        number = next(n for n, row in enumerate(rows) if row["control"] == "0" and row["device"] == "opendot")
        other = {"device": "stock", "phrase": "alexa-stop", "sound": "music", "distance": "9m",
                 "level_db": "-3.0", "voice": "nobody", "pair": "alarm-9999", "control": "1",
                 "status": "maybe", "attempt": "3", "latency_s": "nan", "latency_min_s": "",
                 "block": "block-9999.wav", "trial": "99"}
        for name, value in other.items():
            changed = [dict(row) for row in rows]
            changed[number][name] = value
            with self.assertRaises(SystemExit, msg=name) as caught:
                self.lines(changed)
            self.assertIn("stop-comparison: ", str(caught.exception))
        for name, value in (("latency_s", "inf"), ("latency_min_s", "0.900"), ("latency_s", "")):
            changed = [dict(row) for row in rows]
            changed[number][name] = value
            with self.assertRaises(SystemExit, msg=name):
                self.lines(changed)

    def test_levels_that_are_not_finite_are_not_comparable(self):
        for bad in (float("nan"), float("inf"), "nan"):
            for levels in ({"word": bad, "opendot": {"alarm": 60}, "stock": {"alarm": 60}},
                           {"word": 60, "opendot": {"alarm": bad}, "stock": {"alarm": bad}},
                           {"word": 60, "opendot": {"alarm": 60}, "stock": {"alarm": bad}}):
                self.assertIn("not comparable", tool.comparable(levels, "alarm"), levels)

    def test_missing_pairs_count_against_the_statement(self):
        clean = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        dropped = [row for row in clean if row["control"] == "1" or int(row["pair"].split("-")[1]) > 9]
        for line in self.lines(dropped)[:2]:
            self.assertIn(tool.OPEN, line)

    def test_missing_pairs_keep_a_worse_device_from_being_called_worse(self):
        rows = rows_for(self.plan, "x", lambda p: p % 9 != 0, lambda p: True)
        self.assertIn(tool.BAD, self.lines(rows)[0])
        gone = [p for p in range(200) if p % 9 != 0][:9]
        dropped = [row for row in rows if row["control"] == "1" or int(row["pair"].split("-")[1]) - 1 not in gone]
        self.assertIn(tool.OPEN, self.lines(dropped)[0])

    def test_a_missing_stop_does_not_improve_the_latency(self):
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        slow = [row for row in ours(rows) if int(row["pair"].split("-")[1]) % 9 == 0]
        for row in slow:
            row["latency_s"] = row["latency_min_s"] = "1.500"
        self.assertNotIn(tool.GOOD, self.lines(rows)[2])
        for row in slow:
            row.update(status="not_stopped", attempt="", latency_s="", latency_min_s="")
        line = self.lines(rows)[2]
        self.assertNotIn(tool.GOOD, line)
        self.assertIn("without a stop", line)
        keys = {(row["block"], row["trial"]) for row in slow[:9]}
        self.assertNotIn(tool.GOOD, self.lines([row for row in rows if (row["block"], row["trial"]) not in keys])[2])

    def test_stops_that_stock_has_and_opendot_lacks_count_against_the_median(self):
        rows = rows_for(self.plan, "x", lambda p: p % 5 > 2, lambda p: True)
        for row in ours(rows):
            if row["status"] == "stopped":
                row["latency_s"] = row["latency_min_s"] = "0.300"
        self.assertNotIn(tool.GOOD, self.lines(rows)[3])

    def test_fewer_than_eight_voices_are_not_enough(self):
        plan = built_plan(voices=7)
        for line in self.lines_of(plan, rows_for(plan, "x", lambda p: True, lambda p: True)):
            self.assertIn(tool.OPEN, line)

    def test_misses_of_one_voice_widen_the_interval(self):
        voices = voice_of(self.plan)
        one = [p for p in sorted(voices) if voices[p] == "v0"][:4]
        spread = [next(p for p in sorted(voices) if voices[p] == f"v{n}") for n in range(4)]
        stock = lambda p: True
        self.assertIn(tool.GOOD, self.lines(rows_for(self.plan, "x", lambda p: p not in spread, stock))[0])
        self.assertIn(tool.OPEN, self.lines(rows_for(self.plan, "x", lambda p: p not in one, stock))[0])

    def test_slow_stops_of_one_voice_widen_the_latency_limits(self):
        voices = voice_of(self.plan)
        one = [p for p in sorted(voices) if voices[p] == "v0"][:4]
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        for row in ours(rows):
            if int(row["pair"].split("-")[1]) - 1 in one:
                row["latency_s"] = row["latency_min_s"] = "0.900"
        self.assertNotIn(tool.GOOD, self.lines(rows)[2])
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        for row in ours(rows):
            if row["voice"] in ("v0", "v1", "v2"):
                row["latency_s"] = row["latency_min_s"] = "0.500"
        self.assertNotIn(tool.GOOD, self.lines(rows)[3])

    def lines_of(self, plan, rows):
        text = tool.report(plan, "x", rows, self.levels, None)
        return [line for line in text.splitlines() if line.startswith("| alarm")]

    def test_false_stops(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "stops.csv"
            with path.open("w", newline="") as stream:
                writer = csv.writer(stream)
                writer.writerow(["device", "kind", "hours", "stops"])
                writer.writerows([["opendot", "alarm-self", 10, 0], ["opendot", "alarm-speech", 6, 0],
                                  ["stock", "alarm-speech", 6, 0], ["opendot", "playback-self", 29, 0],
                                  ["opendot", "room-speech", 10, 12], ["stock", "room-speech", 10, 0]])
            found = {line.split("|")[1].strip(): line for line in tool.false_stop_lines(path)[2:]}
        self.assertIn(tool.GOOD, found["melody dismisses itself"])
        self.assertIn(tool.GOOD, found["speech without the word dismisses a ringing timer"])
        self.assertIn(tool.OPEN, found["played music or speech stops itself"])
        self.assertIn(tool.BAD, found["speech in the room stops the playback"])

    def stops(self, *sessions):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "stops.csv"
            with path.open("w", newline="") as stream:
                writer = csv.writer(stream)
                writer.writerow(["device", "kind", "hours", "stops"])
                writer.writerows(sessions)
            return {line.split("|")[1].strip(): line.split("|")[-2].strip()
                    for line in tool.false_stop_lines(path)[2:]}

    def test_false_stop_limits_are_exact_and_need_their_hours(self):
        own = "played music or speech stops itself"
        self.assertEqual(self.stops(["opendot", "playback-self", 30, 0])[own], tool.GOOD)
        self.assertEqual(self.stops(*[["opendot", "playback-self", 10, 0]] * 3)[own], tool.GOOD)
        self.assertIn(tool.OPEN, self.stops(["opendot", "playback-self", 29, 0])[own])
        self.assertEqual(self.stops(["opendot", "playback-self", 46, 1])[own], tool.OPEN)
        self.assertEqual(self.stops(["opendot", "playback-self", 1, 20])[own], tool.BAD)
        self.assertIn(tool.OPEN, self.stops(["opendot", "alarm-self", 9.9, 0])["melody dismisses itself"])
        for kind, label, fewest in (("alarm-speech", "speech without the word dismisses a ringing timer", 6),
                                    ("room-speech", "speech in the room stops the playback", 10)):
            for short in ("opendot", "stock"):
                sessions = [[device, kind, fewest - 1 if device == short else 100, 0]
                            for device in ("opendot", "stock")]
                self.assertIn(tool.OPEN, self.stops(*sessions)[label], (kind, short))

    def test_rows_of_another_plan_or_twice_are_refused(self):
        rows = rows_for(self.plan, "y", lambda p: True, lambda p: True)
        with self.assertRaises(SystemExit):
            tool.report(self.plan, "x", rows, self.levels, None)
        rows = rows_for(self.plan, "x", lambda p: True, lambda p: True)
        with self.assertRaises(SystemExit):
            tool.report(self.plan, "x", rows + rows, self.levels, None)


def silence_judged(sound, attempts, word):
    at = tool.BEFORE + 1
    spans = [[1.0 + n * 7.0 + 0.1, 1.0 + n * 7.0 + 0.1 + word] for n in range(attempts)]
    count = round((at + spans[-1][1] + tool.WINDOW + tool.HOLD + 3) / tool.FRAME)
    levels = [1000 if sound(index * tool.FRAME - at) else 1 for index in range(count)]
    return tool.judge(levels, 10, at, spans), spans


class Silence(unittest.TestCase):
    def test_a_pause_after_the_word_is_no_stop(self):
        result, _ = silence_judged(lambda t: not 1.8 <= t < 5.5, 1, 0.7)
        self.assertNotEqual(result[0], "stopped", result)

    def test_a_sound_that_goes_on_is_never_stopped(self):
        for attempts in (1, 2):
            for word in (0.7, 1.2):
                for pause in (1.0, 2.0, 3.0, 3.5):
                    for loud in (0.1, 0.5, 1.0):
                        period = loud + pause
                        for step in range(round(period * 10)):
                            result, _ = silence_judged(lambda t: (t - step / 10) % period < loud, attempts, word)
                            self.assertNotEqual(result[0], "stopped", (attempts, word, loud, pause, step))
                    for step in range(-30, round((attempts * 7 + 5) * 10)):
                        start = step / 10
                        result, _ = silence_judged(lambda t: not start <= t < start + pause, attempts, word)
                        self.assertNotEqual(result[0], "stopped", (attempts, word, pause, start))

    def test_a_sound_that_ends_is_stopped_wherever_it_ends(self):
        for attempts in (1, 2):
            for word in (0.7, 1.2):
                for number in range(attempts):
                    start = 1.1 + 7.0 * number
                    end = start + word
                    for step in range(round((start - 0.4) * 100), round((end + tool.WINDOW) * 100), 10):
                        last = step / 100
                        if number + 1 < attempts and last > start + 6.5 or number and last <= 1.1 + word + tool.WINDOW:
                            continue
                        for sound in (lambda t: t < last, lambda t: t < last and not start - 3 <= t < start - 0.5):
                            result, _ = silence_judged(sound, attempts, word)
                            self.assertEqual(result[:2], ("stopped", str(number + 1)), (attempts, word, last, result))

    def test_a_sound_hidden_under_a_word_does_not_join_two_pauses(self):
        result, _ = silence_judged(lambda t: t < 1.1 or 5.0 <= t < 5.1 or 8.1 <= t < 9.1 or t >= 12.0, 2, 0.7)
        self.assertNotEqual(result[0], "stopped", result)

    def test_a_stop_after_the_window_is_none(self):
        result, _ = silence_judged(lambda t: t < 1.8 + tool.WINDOW + 0.1, 1, 0.7)
        self.assertEqual(result[0], "not_stopped")


class Simulated(unittest.TestCase):
    plan = built_plan()

    def verdicts(self, rate, stock_rate, seeds):
        planned = tool.planned_pairs(self.plan, "alarm")
        found = []
        for seed in range(seeds):
            draw = random.Random(1000 + seed)
            hard = [draw.random() for _ in range(self.plan["pairs_per_sound"])]

            def device(share):
                hits = [draw.random() < (0.3 if value < 0.04 else share / 0.972) for value in hard]
                return lambda pair: hits[pair]

            rows = rows_for(self.plan, "x", device(rate), device(stock_rate))
            found.append(tool.recall_line(rows, "alarm", 2, planned)[1])
        return found

    def test_the_rate_of_statements_matches_the_devices(self):
        for label, rate, stock_rate, seeds, fewest, most in (("better", 0.97, 0.92, 20, 0.95, 1),
                                                             ("equal", 0.96, 0.96, 20, 0.6, 1),
                                                             ("slightly worse", 0.89, 0.96, 40, 0, 0.05),
                                                             ("much worse", 0.66, 0.96, 10, 0, 0)):
            found = self.verdicts(rate, stock_rate, seeds)
            share = found.count(tool.GOOD) / seeds
            self.assertGreaterEqual(share, fewest, label)
            self.assertLessEqual(share, most, label)
            if label == "much worse":
                self.assertEqual(found.count(tool.BAD), seeds)


if __name__ == "__main__":
    unittest.main()

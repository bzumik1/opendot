# SPDX-License-Identifier: MIT OR Apache-2.0
import copy
import subprocess
import sys
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest import mock

from tests import fixture
from wwt import contract, harness, manifest, recipe, verify
from wwt.bank import Bank, Writer
from wwt.common import HERE, Refused, sha256

RATE = fixture.RATE


class Scores(unittest.TestCase):
    def test_positives(self):
        items = [{"length": 9 * RATE, "start": 2 * RATE, "end": 3 * RATE}] * 6
        answers = [
            {"detections": [[3 * RATE + 1600, 250], [3 * RATE + 8000, 250]]},
            {"detections": [[3 * RATE - 1600, 250], [8 * RATE, 250]]},
            {"detections": [[RATE, 250]]},
            {"detections": []},
            {"detections": [[4 * RATE + 1, 250]]},
            {"detections": [[2 * RATE + RATE // 2, 250]]},
        ]
        result = verify.score_positives(items, answers)
        self.assertEqual(result["missed"], 4)
        self.assertEqual(result["false_rejects"], 0.6667)
        self.assertEqual((result["stray"], result["stray_share"]), (5, 0.8333))
        self.assertEqual(
            result["latency_ms"], {"median": -100.0, "p95": 100.0, "max": 100.0}
        )

    def test_near_misses(self):
        items = [{"text": "one"}, {"text": "one"}, {"text": "two"}, {"text": "three"}]
        answers = [{"detections": found} for found in ([[1, 2], [3, 4]], [], [], [])]
        result = verify.score_near_misses(items, answers)
        self.assertEqual((result["accepted"], result["near_miss_accepts"]), (1, 0.25))
        self.assertEqual(result["by_text"], {"one": [1, 2]})

    def test_negatives(self):
        items = [{"length": 1801 * RATE}] * 4 + [{"length": RATE // 2}]
        answers = [
            {"detections": found} for found in ([[1, 2]], [[1, 2]] * 2, [], [], [])
        ]
        result = verify.score_negatives(items, answers)
        self.assertEqual((result["hours"], result["accepted"]), (2.0, 3))
        self.assertEqual(result["false_accepts_per_hour"], 1.5)

    def test_bounds(self):
        self.assertAlmostEqual(verify.rate_bound(0, 1), 2.9957, 3)
        self.assertAlmostEqual(verify.rate_bound(3, 1), 7.7537, 3)
        self.assertAlmostEqual(verify.share_bound(5, 100), 0.0992, 3)
        self.assertIsNone(verify.share_bound(0, 0))
        self.assertIsNone(verify.rate_bound(0, 0))

    def test_percentile(self):
        self.assertEqual(verify.percentile(list(range(1, 101)), 0.95), 95)
        self.assertEqual(verify.percentile([7], 0.5), 7)
        self.assertIsNone(verify.percentile([], 0.5))

    def test_the_choice_of_the_cutoff(self):
        def result(missed, accepts, near, noise=0.0, stray=0.0):
            return {
                "positive": {
                    "false_rejects": missed,
                    "stray_share": stray,
                    "latency_ms": {"p95": 1},
                },
                "negative": {"false_accepts_per_hour": accepts},
                "noise": {"false_accepts_per_hour": noise},
                "near_miss": {"near_miss_accepts": near},
            }

        limits = {
            "false_rejects": 0.05,
            "false_accepts_per_hour": 0.5,
            "noise_accepts_per_hour": 1,
            "stray": 0.01,
            "near_miss_accepts": 0.05,
            "latency_p95_ms": 500,
        }
        plan = {"acceptance": limits, "selection": {"false_accepts_per_hour": 0.25}}
        results = {
            170: result(0.0, 0.4, 0.01),
            180: result(0.01, 2.0, 0.01),
            190: result(0.01, 0.2, 0.01, noise=1.5),
            195: result(0.01, 0.2, 0.01, stray=0.02),
            200: result(0.02, 0.2, 0.01),
            220: result(0.02, 0.1, 0.01),
            240: result(0.09, 0.0, 0.0),
        }
        self.assertEqual(verify.choose(results, plan), 220)
        reason = "180: false_accepts_per_hour 2.0; 195: stray 0.02$"
        with self.assertRaisesRegex(Refused, reason):
            verify.choose({cutoff: results[cutoff] for cutoff in (195, 180)}, plan)
        with self.assertRaisesRegex(Refused, "240: false_rejects 0.09$"):
            verify.choose({240: results[240]}, plan)

    def test_the_test_set_stays_closed_without_a_cutoff(self):
        opened = []

        @contextmanager
        def banks(directory, split):
            opened.append(split)
            yield {kind: mock.Mock(sha256="") for kind in verify.KINDS}

        with (
            mock.patch.object(verify, "read_regular", return_value=b""),
            mock.patch.object(verify.contract, "inspect", return_value={}),
            mock.patch.object(verify, "open_banks", banks),
            mock.patch.object(verify, "measure", return_value=({}, [])),
            mock.patch.object(verify, "choose", side_effect=Refused("none")),
            self.assertRaisesRegex(Refused, "none"),
        ):
            verify.run({"cutoffs": [200, 210]}, "model", "prepared", "harness", 1)
        self.assertEqual(opened, ["validate"])

    def test_a_given_cutoff_needs_its_own_report(self):
        for option in (("--cutoff", "200"), ("--model", "other.tflite")):
            with tempfile.TemporaryDirectory() as work:
                told = subprocess.run(
                    [sys.executable, "-I", HERE / "run.py", "verify", "--work", work]
                    + list(option),
                    capture_output=True,
                    text=True,
                    check=False,
                )
            self.assertEqual(told.returncode, 1)
            self.assertIn("needs --report", told.stderr)

    def test_a_value_that_is_missing_does_not_pass(self):
        result = {
            "positive": {
                "false_rejects": 1.0,
                "stray_share": None,
                "latency_ms": {"p95": None},
            },
            "negative": {"false_accepts_per_hour": None},
            "noise": {"false_accepts_per_hour": 0.0},
            "near_miss": {"near_miss_accepts": 0.0},
        }
        limits = {
            "false_rejects": 1,
            "false_accepts_per_hour": 1,
            "noise_accepts_per_hour": 1,
            "stray": 1,
            "near_miss_accepts": 1,
            "latency_p95_ms": 500,
        }
        passed = {
            name: check["passed"]
            for name, check in verify.meets(result, limits).items()
        }
        self.assertEqual(
            passed,
            {
                "false_rejects": True,
                "false_accepts_per_hour": False,
                "noise_accepts_per_hour": True,
                "stray": False,
                "near_miss_accepts": True,
                "latency_p95_ms": False,
            },
        )


class Runner(unittest.TestCase):
    def setUp(self):
        self.binary = fixture.binary()
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.model = self.folder / "model.tflite"
        self.model.write_bytes(fixture.loudness_model())
        self.digest = sha256(self.model.read_bytes())
        loaded = manifest.load_manifest()
        self.recipe = copy.deepcopy(recipe.load_recipe(recipe.RECIPE, loaded))
        self.recipe["cutoffs"] = [150, 200]
        self.recipe["budgets"]["real_time_factor"] = 1
        for split in ("validate", "test"):
            self.banks(split)

    def banks(self, split, spoiled=False):
        quiet, loud = fixture.silence(2.2), fixture.noise(0.5, 9000)
        clip = quiet + loud + fixture.silence(1.5)
        start, size = len(quiet) // 2, len(loud) // 2
        facts = {"start": start - RATE // 2, "end": start + size, "text": "a"}
        contents = {
            "positive": [(clip, facts)] * 6,
            "near_miss": [(fixture.silence(4), {"text": "b"})] * 3,
            "speech": [(clip if spoiled else fixture.silence(40), {})],
            "noise": [(fixture.silence(40), {})] * 2,
        }
        for kind, items in contents.items():
            writer = Writer(self.folder, verify.bank_name(split, kind), 2)
            for data, extra in items:
                writer.add(data, **extra)
            writer.close()

    def run_it(self, workers=2, **options):
        return verify.run(
            self.recipe, self.model, self.folder, self.binary, workers, **options
        )

    def test_a_model_that_passes(self):
        report = self.run_it()
        self.assertTrue(report["passed"], report["checks"])
        self.assertEqual(report["cutoff"], 200)
        self.assertEqual(report["test"]["positive"]["missed"], 0)
        self.assertEqual(report["test"]["negative"]["accepted"], 0)
        self.assertEqual(report["contract"]["macs_per_second"], 4000)
        self.assertGreater(report["detector_bytes"], self.model.stat().st_size)
        self.assertEqual(sorted(report), sorted(verify.REPORT_KEYS))

    def test_two_runs_give_the_same_report(self):
        first, second = self.run_it(1), self.run_it(3)
        self.assertEqual(verify.repeatable(first), verify.repeatable(second))

    def test_a_false_accept_fails(self):
        self.banks("test", spoiled=True)
        report = self.run_it()
        self.assertFalse(report["passed"])
        self.assertFalse(report["checks"]["false_accepts_per_hour"]["passed"])

    def test_the_test_data_do_not_choose_the_cutoff(self):
        self.banks("test", spoiled=True)
        spoiled = self.run_it()
        self.banks("test")
        clean = self.run_it()
        self.assertEqual(spoiled["cutoff"], clean["cutoff"])
        self.assertEqual(spoiled["validate"], clean["validate"])

    def test_a_deaf_model_fails(self):
        self.model.write_bytes(fixture.loudness_model(threshold=60.0))
        report = self.run_it(cutoff=200)
        self.assertEqual(report["test"]["positive"]["false_rejects"], 1.0)
        self.assertFalse(report["passed"])

    def test_every_budget_is_enforced(self):
        shipped = copy.deepcopy(self.recipe["budgets"])
        for name in ("model_bytes", "detector_bytes", "macs_per_second"):
            with self.subTest(name):
                self.recipe["budgets"] = shipped | {name: 100}
                report = self.run_it(cutoff=200)
                self.assertFalse(report["checks"][name]["passed"])
                self.assertFalse(report["passed"])
        self.recipe["budgets"] = shipped | {"real_time_factor": 10**9}
        self.assertFalse(self.run_it(cutoff=200)["passed"])

    def test_a_bank_that_changed(self):
        path = self.folder / "verify-test-noise.bin"
        data = bytearray(path.read_bytes())
        data[0] ^= 1
        path.write_bytes(data)
        with self.assertRaisesRegex(Refused, "does not have its SHA-256"):
            self.run_it()

    def test_the_runner_refuses_another_model(self):
        clips = [fixture.silence(1)]
        with self.assertRaises(Refused):
            harness.detect(self.binary, self.model, "0" * 64, 200, clips)
        other = self.folder / "other.tflite"
        other.write_bytes(fixture.loudness_model(codes=(22, 9, 25, 114)))
        with self.assertRaises(Refused):
            harness.detect(self.binary, other, sha256(other.read_bytes()), 200, clips)

    def test_the_runner_takes_what_the_contract_allows(self):
        refused = 0
        for changes in (
            {},
            {"slots": 1},
            {"slots": 10},
            {"slots": 11},
            {"channels": 39},
            {"output_kind": 9},
            {"input_scale": 0.2},
            {"output_scale": 1 / 255},
        ):
            with self.subTest(changes):
                data = fixture.loudness_model(**changes)
                self.model.write_bytes(data)
                try:
                    contract.inspect(data)
                except Refused:
                    refused += 1
                    continue
                clips = [fixture.silence(1)]
                harness.detect(self.binary, self.model, sha256(data), 200, clips)
        self.assertEqual(refused, 5)

    def test_the_warm_up_needs_quiet(self):
        clips = [fixture.noise(3, 9000), fixture.silence(2) + fixture.noise(1, 9000)]
        answers, _ = harness.detect(self.binary, self.model, self.digest, 200, clips)
        self.assertEqual(answers[0]["detections"], [])
        self.assertEqual(len(answers[1]["detections"]), 1)

    def test_a_clip_does_not_change_the_next(self):
        clip = fixture.silence(2) + fixture.noise(1, 9000)
        many, _ = harness.detect(self.binary, self.model, self.digest, 200, [clip] * 3)
        self.assertEqual(many[0], many[1])
        self.assertEqual(many[0], many[2])

    def test_features(self):
        clips = [fixture.noise(1, 9000), b"", fixture.silence(1)]
        rows = harness.features(self.binary, clips)
        self.assertEqual([len(row) for row in rows], [98 * 80, 0, 98 * 80])
        self.assertEqual(rows, harness.features(self.binary, clips))


class Banks(unittest.TestCase):
    def test_a_bank(self):
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            writer = Writer(folder, "one", 2)
            writer.add(b"abcd", text="x")
            writer.add(b"")
            writer.add(b"ef")
            facts = writer.close()
            with Bank(folder, "one") as bank:
                self.assertEqual(len(bank), 3)
                self.assertEqual(
                    [bank.read(i) for i in range(3)], [b"abcd", b"", b"ef"]
                )
                self.assertEqual(bank.sha256, facts["sha256"])
            writer = Writer(folder, "two", 2)
            with self.assertRaisesRegex(Refused, "does not fit its bank"):
                writer.add(b"abc")
            writer.close()
            (folder / "one.bin").write_bytes(b"abcdeg")
            with self.assertRaisesRegex(Refused, "does not have its SHA-256"):
                Bank(folder, "one")

# SPDX-License-Identifier: MIT OR Apache-2.0
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch, Mock

from evidence import agreement

from inputs import audit, Source, open_banks, EXTRA
from mine import maxima, stages, scan, scan_item, scaled, bank, select
import numpy as np
from render import gap, window, crop, gain, active
from rank import choose, qualify
from measure import encode


class Training(unittest.TestCase):
    def test_required_banks(self):
        with (
            patch("inputs.PILOT", False),
            patch("inputs.inventory", return_value=([], {})),
            patch("inputs.Source") as source,
        ):

            def missing(name, *args):
                if name.startswith("multi"):
                    raise FileNotFoundError(name)
                return Mock()

            source.side_effect = missing
            self.assertRaises(FileNotFoundError, open_banks, True)
            with patch("inputs.PILOT", True):
                self.assertFalse(set(open_banks(True)).intersection(EXTRA))
        with self.assertRaises(KeyError):
            Source("multi-human-test")

    def test_multilingual_overlap(self):
        def bank(name, *args):
            row = {"id": name, "session": "same", "pcm": name}
            return Mock(items=[row])

        with (
            patch("inputs.PILOT", False),
            patch("inputs.inventory", return_value=([], {})),
            patch("inputs.Source", side_effect=bank),
            self.assertRaisesRegex(ValueError, "multilingual overlap"),
        ):
            open_banks(True)

    def test_reserved_reader_and_item(self):
        excluded = [{"index": 5, "group": "r"}]
        audit([(6, "other")], excluded, [], [])
        for row in ((5, "other"), (6, "r")):
            with self.assertRaises(ValueError):
                audit([row], excluded, [], [])

    def test_excluded_uploads(self):
        for part in ("dev", "cal", "test"):
            row = {
                "id": "a",
                "group": "x",
                "partition": part,
                "quarantine": [],
                "verifier": part == "train",
            }
            with self.assertRaises(ValueError):
                audit([], [], [("a", "x")], [row])
        row.update(partition="train", verifier=True)
        with patch("inputs.PILOT", True), self.assertRaises(ValueError):
            audit([], [], [("a", "x")], [row])
        with patch("inputs.PILOT", False):
            audit([], [], [("a", "x")], [row])
        row.update(partition="train", verifier=False)
        audit([], [], [("a", "x")], [row])
        row.update(quarantine=["short"])
        with self.assertRaises(ValueError):
            audit([], [], [("a", "x")], [row])

    def test_one_breath(self):
        rng = np.random.default_rng(26001226)
        pauses = [q for _ in range(50000) if (q := gap(rng)) is not None]
        self.assertAlmostEqual(len(pauses) / 50000, 0.35, delta=0.01)
        self.assertAlmostEqual(pauses.count(0) / len(pauses), 0.25, delta=0.015)
        self.assertLessEqual(max(pauses), 4800)
        self.assertGreater(max(pauses), 4750)

    def test_alignment(self):
        x = np.arange(600)[:, None] * np.ones((1, 40))
        frames = window(x, 416)
        self.assertEqual(frames.shape, (213, 40))
        self.assertEqual((frames[192, 0] + 3) * 160, 64320 - 640)
        self.assertEqual((frames[-1, 0] + 3) * 160, 64320 + 2560)

    def test_mining_levels(self):
        bank = type(
            "Bank",
            (),
            {
                "path_name": "multi-speech-train",
                "pin": "example",
                "__getitem__": lambda self, i: np.full(20000, i, np.int16),
            },
        )()
        self.assertEqual(scan_item(bank, 2, 10000, None, None), [])
        with patch("mine.scan", side_effect=[[(1, 0, 104)], [(2, 0, 104)]]) as scan_mock:
            peaks = scan_item(bank, 200, 10000, None, None)
            self.assertEqual(scan_mock.call_count, 2)
            self.assertEqual(len(peaks), 1)
            np.testing.assert_array_equal(
                scaled(bank[200], peaks[0][-1]), scan_mock.call_args.args[0]
            )
        x = bank[200].astype(float)
        self.assertAlmostEqual(20 * np.log10(active(x * gain(x, -30)) / 32768), -30)

    def test_reset(self):
        front = Mock()
        front.features.return_value = np.ones((300, 40), np.int8)
        rng = Mock()
        rng.random.side_effect = [0, 0]
        pcm = np.arange(60000)
        with patch("render.PILOT", False):
            x = crop(pcm, 40000, 40000, rng, front)
        np.testing.assert_array_equal(front.features.call_args.args[0], pcm[(264 - 116) * 160 :])
        self.assertTrue(np.all(x[:97] == -128))
        self.assertTrue(np.all(x[97:] == 1))
        for i in range(6):
            self.assertEqual((x[i * 4 : i * 4 + 193, 0] == 1).sum(), 96 + i * 4)
        with self.assertRaises(ValueError):
            window(x, 105)

    def test_hit_resets_frontend(self):
        front, predict = Mock(), Mock()
        front.features.side_effect = lambda pcm: np.ones((len(pcm) // 160 - 2, 40), np.int8)
        predict.return_value.numpy.side_effect = [np.array([0.75] * 29), np.array([0.5] * 3)]
        pcm = np.arange(33920)
        self.assertEqual(scan(pcm, front, predict), [(2.25, 0, 104), (1.5, 16960, 104)])
        np.testing.assert_array_equal(front.features.call_args.args[0], pcm[16960:])
        self.assertTrue(np.all(predict.call_args.args[0][0, :97] == -128))
        self.assertEqual(maxima(np.array([1.0, 1.0, 1.0, 0.0])), [(3.0, 104)])

    def test_evidence(self):
        rescue = Mock(return_value=True)
        hits = {"stock128": [[20000, 130]], "r290": [[18000, 95]]}
        spans = [[8000, 40000]]
        self.assertEqual(agreement(spans, hits, 50000, rescue), [[6080, 21920, "paired"]])
        hits["r290"] = [[12000, 95]]
        self.assertFalse(agreement(spans, hits, 50000, rescue))
        rescue.assert_not_called()
        self.assertEqual(
            agreement(spans, dict.fromkeys(hits, ()), 50000, rescue), [[12160, 40000, "asr"]]
        )
        rescue.assert_called_once_with(8000, 40000)

    def test_stock_alone(self):
        rescue = Mock(return_value=True)
        hits = {"stock128": [[20000, 130]], "r290": []}
        self.assertEqual(agreement([[8000, 40000]], hits, 50000, rescue), [[6080, 21920, "stock"]])
        self.assertFalse(
            agreement([[8000, 40000]], {"stock128": [], "r290": [[20000, 95]]}, 50000, rescue)
        )
        spans = [[8000, 20000], [22000, 40000]]
        hits = {"stock128": [[26000, 130]], "r290": [[27000, 95]]}
        self.assertEqual(agreement(spans, hits, 50000, rescue), [[6080, 21920, "paired"]])
        hits = {"stock128": [[19000, 140], [38000, 130]], "r290": [[37000, 95]]}
        self.assertEqual(
            agreement(spans, hits, 50000, rescue),
            [[6080, 20920, "stock"], [20080, 39920, "paired"]],
        )
        rescue.assert_not_called()

    def test_mining(self):
        peaks = maxima(np.random.default_rng(1).random(1600))
        self.assertEqual(len(peaks), 10)
        self.assertTrue(all(abs(a - b) >= 100 for _, a in peaks for _, b in peaks if a != b))
        self.assertEqual(stages(60000), [10000, 20000, 35000, 50000])

    def test_mining_resume(self):
        with (
            TemporaryDirectory() as tmp,
            patch("mine.OUT", Path(tmp)),
            patch("mine.SIZE", 1),
            patch("labels.load_asr"),
            patch("labels.label", return_value={"asr": False}),
        ):
            folder = Path(tmp) / "runs/T"
            folder.mkdir(parents=True)
            self.assertIsNone(bank("T", 10000, 60000, 10000))
            with self.assertRaises(FileNotFoundError):
                bank("T", 10000, 60000, 20000)
            with self.assertRaises(ValueError):
                bank("T", 10001, 60000, 10000)
            front = Mock()
            front.features.side_effect = lambda pcm: np.full(
                (len(pcm) // 160 - 2, 40), pcm[0], np.int8
            )
            src = [[np.r_[np.zeros(16960, np.int16), np.full(16960, 5, np.int16)]]]
            select([(2.0, 0, 0, 16960, 104, 2.0)], src, front, folder, 10000, None)
            x = bank("T", 10000, 60000, 20000)
            self.assertEqual(x.shape, (1, 213, 40))
            self.assertTrue(np.all(x[0, :109] == -128))
            self.assertTrue(np.all(x[0, 109:] == 10))

    def test_strict_cutoffs(self):
        values = {
            "missed_clear": 0.15,
            "macro": 0.15,
            "noise_false_accepts_per_hour": 1.0,
            "speech_false_accepts_per_hour": 0.10,
            "similar_accepted": 0.05,
            "further_hits": 0.01,
            "latency_p95_ms": 500,
        }
        self.assertEqual(qualify(values, 128, False), [])
        for c in (0, 127, 255):
            self.assertEqual(qualify(values, c, False), ["cutoff"])
        values["speech_false_accepts_per_hour"] = 1.99
        self.assertEqual(qualify(values, 64, True), [])
        self.assertTrue(qualify(values, 254, False))

    def test_timing(self):
        events = [[16320, 2, [16000, 1], [19000, 2]], [16320, 1, [16000, 1]]]
        x = encode(events, {"start": 12000, "end": 20000}, True)
        self.assertEqual(x.tolist(), [[16320, 2, -1000], [16320, 1, 2**30]])

    def test_selection_order(self):
        labels = (list("abcdef"), ["en", "cs", "sk", "fr", "de", "en"])
        points = {
            str(i): {"mac": mac, "step": step, "cutoff": cut, "pooled": 0.25, "failed": []}
            for i, (mac, step, cut) in enumerate(
                [(2, 1, 200), (1, 2, 200), (1, 1, 150), (1, 1, 151)]
            )
        }
        misses = {key: np.array([0.5, 0, 0.5, 0, 0.5, 0]) for key in points}
        self.assertEqual(choose(points, misses, labels), "3")
        for p in points.values():
            p["failed"] = ["macro"]
        self.assertIsNone(choose(points, misses, labels))


if __name__ == "__main__":
    unittest.main()

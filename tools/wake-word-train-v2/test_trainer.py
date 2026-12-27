# SPDX-License-Identifier: MIT OR Apache-2.0
import unittest

from inputs import audit
from mine import maxima, stages
import numpy as np
from render import gap, window
from rank import choose, qualify
from measure import encode


class Training(unittest.TestCase):
    def test_reserved_reader_and_item(self):
        excluded = [{"index": 5, "group": "r"}]
        audit([(6, "other")], excluded, [], [])
        for row in ((5, "other"), (6, "r")):
            with self.assertRaises(ValueError):
                audit([row], excluded, [], [])

    def test_excluded_uploads(self):
        for part in ("train", "dev", "cal", "test"):
            row = {
                "id": "a",
                "group": "x",
                "partition": part,
                "quarantine": [],
                "verifier": part == "train",
            }
            with self.assertRaises(ValueError):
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
        frames = window(x, 64000)
        self.assertEqual(frames.shape, (213, 40))
        self.assertEqual((frames[192, 0] + 3) * 160, 64000 - 640)
        self.assertEqual((frames[-1, 0] + 3) * 160, 64000 + 2560)

    def test_mining(self):
        peaks = maxima(np.random.default_rng(1).random(1600))
        self.assertEqual(len(peaks), 10)
        self.assertTrue(all(abs(a - b) >= 100 for _, a in peaks for _, b in peaks if a != b))
        self.assertEqual(stages(60000), [15000, 35000])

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

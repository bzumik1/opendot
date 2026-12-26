import json
import math
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import numpy as np

from corpus import Partition, intervals
from freeze import assign, sha
from labels import corroborated
from metrics import match, paired, poisson, timing
from runtime import Trigger
from scenes import convolve, draw, mix, room


class SplitTest(unittest.TestCase):
    def test_cuts(self):
        facts = {
            f"{lang}{i}": dict(lang=lang) for i in range(100) for lang in ("cs", "sk", "en", "fi")
        }
        groups = {key: [key] for key in facts}
        result = assign(groups, facts)
        for lang, cuts in (
            ("cs", [55, 10, 10, 25]),
            ("sk", [55, 10, 10, 25]),
            ("en", [70, 10, 10, 10]),
            ("fi", [0, 0, 0, 100]),
        ):
            self.assertEqual(
                [
                    sum(k.startswith(lang) and p == part for k, p in result.items())
                    for part in ("train", "dev", "cal", "test")
                ],
                cuts,
            )
        self.assertEqual(assign({"en1": ["en1", "fi1", "en2"]}, facts), {"en1": "test"})

    def test_spent(self):
        with tempfile.TemporaryDirectory() as temp:
            class DummyRoot(type(Path())):
                def __truediv__(self, value):
                    return super().__truediv__("mock-ledger" if value == "access.jsonl" else value)

            path = DummyRoot(temp)
            out = path / "run/bench"
            out.mkdir(parents=True)
            data = b'{"partition":"dev","id":"a"}\n{"partition":"test","id":"b"}\n'
            (out / "split.jsonl").write_bytes(data)
            with patch("corpus.SPLIT", sha(data)):
                for part in ("test", "cal"):
                    with self.assertRaises(PermissionError):
                        Partition(path, part, "f" * 64)
                self.assertFalse((out / "access.jsonl").exists())
                dev = Partition(path, "dev", "unused")
                with self.assertRaises(KeyError):
                    dev.read("b")
                first = Partition(path, "test", "a" * 64, unblind=True)
                first.record("b")
                with self.assertRaises(PermissionError):
                    Partition(path, "test", "a" * 64, unblind=True)
                with self.assertRaises(PermissionError):
                    Partition(path, "test", "b" * 64, unblind=True, resume=True)
                Partition(path, "test", "a" * 64, unblind=True, resume=True).record("complete")
                with self.assertRaises(PermissionError):
                    Partition(path, "test", "a" * 64, unblind=True, resume=True)
                Partition(path, "cal", "b" * 64, calibrate=True)
                records = list(map(json.loads, (out / "access.jsonl").read_text().splitlines()))
                self.assertEqual(
                    [r["action"] for r in records], ["open", "b", "resume", "complete", "open"]
                )
                (out / "split.jsonl").write_bytes(data + b"\n")
                with self.assertRaises(ValueError):
                    Partition(path, "dev", "unused")


class StatsTest(unittest.TestCase):
    def test_poisson(self):
        p = poisson(0, 30)
        self.assertAlmostEqual(p["upper"], -math.log(0.05) / 30)
        self.assertAlmostEqual(p["ci"][1], -math.log(0.025) / 30)
        mean = poisson(1, 1)["upper"]
        self.assertAlmostEqual(math.exp(-mean) * (1 + mean), 0.05)
        for n, hours in enumerate([30, 48, 63, 78]):
            self.assertLess(poisson(n, hours)["upper"], 0.1)
            self.assertGreater(poisson(n, hours - 1)["upper"], 0.1)
        self.assertLess(poisson(4, 100)["upper"], 0.1)
        self.assertGreater(poisson(5, 100)["upper"], 0.1)
        with self.assertRaises(ValueError):
            poisson(0, 0)

    def test_cluster_pairing(self):
        obs = [[0, 1], [1, 0], [1, 0], [0, 0], [1, 1]]
        result = paired(list("aabcd"), ["cs", "cs", "cs", "en", "pl"], obs, np.ones((5, 2)))
        self.assertEqual(result["groups"], 4)
        self.assertAlmostEqual(result["pooled"]["point"][0], 0.6)
        self.assertAlmostEqual(result["macro"]["point"][0], 0.625)
        self.assertAlmostEqual(result["worst"]["point"][0], 1)
        self.assertEqual(result["bins"]["cs"]["point"], [0.75, 0.25])
        self.assertEqual(result["bins"]["cs"]["delta"][0]["ci"], [-1, 0])
        repeated = paired(["a", "b"], ["en"] * 2, [[1, 1], [0, 0]], [[1, 1], [2, 2]])
        self.assertEqual(repeated["pooled"]["delta"][0]["ci"], [0, 0])
        self.assertEqual(repeated["pooled"]["point"], [1 / 3, 1 / 3])

    def test_match(self):
        attempts = [(0, 16000), (20000, 36000)]
        m = match(attempts, [8000, 8001, 30000, 52000])
        self.assertEqual(m["latencies"], [-7999 / 16, -375])
        self.assertEqual(m["early"], [8000])
        self.assertEqual(m["extras"], [8000, 52000])
        self.assertEqual(match(attempts, [32000])["latencies"], [1000, None])
        self.assertEqual(match(attempts, [32001])["latencies"], [None, -3999 / 16])
        self.assertEqual(match(attempts, [13600, 44000], True)["latencies"], [-150, 500])
        self.assertEqual(match(attempts, [13599, 44001], True)["latencies"], [None, None])
        self.assertEqual(match(attempts, [20800, 40801])["by300"], 1)
        with self.assertRaises(ValueError):
            match([(0, 20000), (15000, 22000)], [])

    def test_common_latency(self):
        rows = [
            dict(
                start=0,
                end=16000,
                answers=dict(a=dict(events=[[17600, 200]]), b=dict(events=events)),
            )
            for events in ([[19200, 200]], [])
        ]
        self.assertEqual(timing(rows, ["a", "b"], False)["common_delta"], [[100, 100, 100]])


class Fake:
    def features(self, x):
        return np.full((max(0, len(x) // 160 - 2), 40), 9, np.int8)


class TriggerTest(unittest.TestCase):
    def test_edges(self):
        samples = np.zeros(212 * 160)
        model = Trigger(Fake(), lambda w: 255, 254)
        self.assertEqual(model.score(samples)["events"], [[16960, 255], [33920, 255]])
        self.assertEqual(model.score(samples)["disabled"], 204 * 160)
        self.assertEqual(Trigger(Fake(), lambda w: 254, 254).score(samples)["events"], [])
        self.assertEqual(model.score(samples[:16959])["events"], [])

    def test_rearm(self):
        scores = iter([200] * 26 + [0, 200, 200, 0, 0, 200, 200])
        seen = []

        def confirm(w):
            seen.append(w.copy())
            return 151 if len(seen) == 2 else 150

        cascade = Trigger(Fake(), lambda w: next(scores), 100, confirm, 150)
        result = cascade.score(np.zeros(134 * 160))
        self.assertEqual(result["calls"], [106 * 160, 134 * 160])
        self.assertEqual(result["events"], [[134 * 160, 151]])
        self.assertTrue(np.all(seen[0][:104] == -128))
        self.assertTrue(np.all(seen[0][104:] == 9))

    def test_call_cap(self):
        scores = iter([200] * 26 + [0, 0, 200, 200] * 7)
        cascade = Trigger(Fake(), lambda w: next(scores), 100, lambda w: 0, 1)
        result = cascade.score(np.zeros(218 * 160))
        self.assertEqual(len(result["calls"]), 6)
        self.assertEqual(len(result["drops"]), 2)


class AudioTest(unittest.TestCase):
    def test_screen(self):
        self.assertTrue(corroborated("OK, Naboo!"))
        self.assertTrue(corroborated("oukej nabú"))
        self.assertFalse(corroborated("Okay bamboo"))
        self.assertFalse(corroborated("notokay nabucco"))
        self.assertEqual(intervals(np.zeros(3200)), [])
        x = np.zeros(48000)
        for start in (1600, 4800, 32000):
            x[start : start + 1600 : 2] = 100
            x[start + 1 : start + 1600 : 2] = -100
        spans = intervals(x)
        self.assertEqual(len(spans), 2)
        self.assertEqual(spans[0], dict(start=1440, end=6560, review=[0, 8480]))

    def test_acoustics(self):
        taps, delay, rt = room(draw("dev", "a", "room"))
        self.assertTrue(0.25 <= rt <= 0.6)
        self.assertEqual(delay, np.flatnonzero(taps)[0])
        self.assertFalse(np.array_equal(taps, room(draw("test", "a", "room"))[0]))
        x = np.zeros(16000)
        x[0] = 1
        np.testing.assert_allclose(convolve(x, taps)[: len(taps)], taps, atol=1e-12)
        signal = np.tile([300.0, -300.0], 160)
        noise = np.tile([1.0, 1.0, -1.0, -1.0], 80)
        y, gain = mix(signal, noise, 20)
        self.assertEqual(gain, 1.0)
        np.testing.assert_array_equal(y, signal + 30 * noise)


if __name__ == "__main__":
    unittest.main()

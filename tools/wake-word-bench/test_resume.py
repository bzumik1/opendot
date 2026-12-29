from pathlib import Path
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import patch

import numpy as np

from meetings import spans
from score import evaluate
from soak import external


class Detector:
    def __init__(self):
        self.calls = 0

    def score(self, pcm):
        self.calls += 1
        return dict(events=[], disabled=len(pcm))


class ResumeTest(unittest.TestCase):
    def test_journal(self):
        part = SimpleNamespace(part="dev", sealed=False, run="a" * 64)
        detector = Detector()
        samples = [(np.zeros(160, "<i2"), dict(id=str(i))) for i in range(3)]

        def interrupted():
            yield samples[0]
            raise InterruptedError

        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            args = (part, {"fake": detector}, {}, "raw", path)
            with patch("score.trials", return_value=interrupted()):
                with self.assertRaises(InterruptedError):
                    evaluate(*args)
            with (path / "raw.part").open("ab") as out:
                out.write(b'{"truncated"')
            with patch("score.trials", return_value=samples):
                evaluate(*args)
                evaluate(*args)
                self.assertEqual(detector.calls, 3)
                (path / "raw.jsonl").write_text("different")
                with self.assertRaises(ValueError):
                    evaluate(*args)

    def test_manifest(self):
        self.assertEqual(
            spans([(200, 300), (0, 100), (500000, 600000)], 510000), [[0, 300], [500000, 510000]]
        )
        self.assertEqual(spans([(0, 200), (50, 80)], 1000), [[0, 200]])
        for part, source in [("dev", "sonyc"), ("dev", "ami"), ("cal", "vox"), ("test", "icsi")]:
            with self.assertRaises(PermissionError):
                list(external(SimpleNamespace(part=part), source, "a" * 64))


if __name__ == "__main__":
    unittest.main()

from contextlib import contextmanager
import json
import sys
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import numpy as np

from audit import exposure
from freeze import sha
from held import reserved, trials
from sdm import merge
from select_ami import disjoint
from soak import external


class SourcesTest(unittest.TestCase):
    def test_merge(self):
        raw = np.arange(30, dtype="<i2").tobytes()
        merged = list(merge([(1, raw[2:10]), (0, raw[:6]), (5, raw[10:20]), (20, raw[40:])]))
        self.assertEqual(merged, [(0, 10, raw[:20]), (20, 30, raw[40:])])
        with self.assertRaises(ValueError):
            list(merge([(0, raw[:10]), (4, raw[10:])]))

    def test_intervals(self):
        rows = [
            dict(a=a, b=b, samples=b - a, shard=i)
            for i, (a, b) in enumerate([(0, 5), (0, 4), (4, 9), (8, 10), (9, 10)])
        ]
        self.assertEqual([r["shard"] for r in disjoint(rows)], [1, 2, 4])
        overlaps = [dict(r, meeting="A", id=str(i), pcm=str(i)) for i, r in enumerate(rows)]
        with self.assertRaises(ValueError):
            exposure(overlaps, "ami", set())

    def test_voice_seal(self):
        for part in ("dev", "cal", "train"):
            with self.assertRaises(PermissionError):
                reserved(SimpleNamespace(part=part, sealed=part == "cal"), {}, "test")

    def test_synthetic_families(self):
        log = []
        part = SimpleNamespace(part="test", sealed=True, record=log.append)

        def speak(voice, jobs, seed, targets):
            self.assertEqual(len(jobs), 16)
            return [None] + [bytes(32000)] * 15

        with (
            patch("held.reserved", return_value=Path("mock")),
            patch.dict(sys.modules, {"wwt": SimpleNamespace(), "wwt.speech": SimpleNamespace(speak=speak)}),
        ):
            rows = list(trials(part, {}))
        self.assertEqual(len(log), 2)
        self.assertEqual(len({meta["id"] for _, meta in rows}), 30)
        self.assertEqual(len({meta["group"] for _, meta in rows}), 8)
        self.assertEqual({meta["lang"] for _, meta in rows}, {"en", "cs"})

    def test_segment_resume(self):
        raw = b"\x00\x01" * 640
        row = dict(id="clip", group="meeting", shard=0, pcm=sha(raw))
        data = (json.dumps(row) + "\n").encode()
        log = []

        @contextmanager
        def stage(root, *args):
            yield root

        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            (path / "ami.jsonl").write_bytes(data)
            part = SimpleNamespace(part="test", root=path, base=path, record=log.append)
            shard = dict(rfilename="sdm/fake", size=0, lfs=dict(sha256="x"))
            with (
                patch("sdm.shards", return_value=[shard]),
                patch("soak.stage", stage),
                patch("sdm.read", return_value=[(row, raw)]),
            ):
                (record,) = external(part, "ami", sha(data))
                self.assertEqual(record[0].tobytes(), raw)
                self.assertEqual(record[1]["group"], row["group"])
                previous = {"clip": dict(pcm=sha(raw))}
                self.assertEqual(list(external(part, "ami", sha(data), previous)), [])
                self.assertEqual(previous, {})
                self.assertEqual(log, ["manifest/ami", "ami/shard/0", "manifest/ami"])


if __name__ == "__main__":
    unittest.main()

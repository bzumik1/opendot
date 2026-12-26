from contextlib import ExitStack
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import numpy as np

from freeze import sha
from metrics import selection_proxy
from preflight import check_run, inventory, preflight
from report import panel_report
from reserve_readers import select
from reserve_vox import split
from runtime import Trigger
from score import compare_reference, implementation, models, reference_sample
from soak import SpeechBackground
from test_bench import Fake


class ReviewTest(unittest.TestCase):
    def test_paired_reset(self):
        ref = Trigger(Fake(), lambda w: 128, 128, paired=127)
        x = np.zeros(2 * 142 * 160)
        self.assertEqual(ref.score(x[:-1])["events"], [[22720, 128]])
        self.assertEqual(ref.score(x)["events"], [[22720, 128], [45440, 128]])
        self.assertEqual(ref.score(x)["disabled"], 32640)
        self.assertEqual(
            Trigger(Fake(), lambda w: 129, 128, paired=0).score(x)["events"][0][0], 16960
        )
        with ExitStack() as stack:
            for c, p in ((128, 129), (128, True), (128, -1), (255, None)):
                with self.assertRaises(ValueError):
                    models(stack, None, {"a": dict(cutoff=c, kind="stream", paired=p)})

    def test_reference(self):
        log = []
        part = SimpleNamespace(record=log.append)
        key = next(str(i) for i in range(1000) if reference_sample("raw", str(i)))
        row = dict(id=key, answers={"t": 5})
        ref = {"t": SimpleNamespace(score=lambda x: x)}
        compare_reference(part, row, "raw", 5, ref)
        self.assertEqual(row["reference"], ["t"])
        with self.assertRaises(ValueError):
            compare_reference(part, row, "raw", 4, ref)
        self.assertEqual(log, ["void"])

    def test_readers(self):
        rows = [dict(index=i, group=g, samples=4) for i, g in enumerate("baca")]
        self.assertEqual([r["index"] for r in select(rows, 4)], [1, 3])
        self.assertEqual([r["index"] for r in select(rows, 9)], [0, 1, 3])
        with self.assertRaises(ValueError):
            select(rows, 17)

    def test_days(self):
        groups = {i: dict(group=i // 2) for i in range(12)}
        rest, dev = split(groups, [dict(group=1)])
        self.assertEqual(dev, {0, 2})
        self.assertEqual(set(rest), set(groups) - {2, 3})

    def test_overlap(self):
        data = np.arange(500, dtype="<i2").tobytes()
        row = dict(samples=500, id="a", pcm=sha(data))
        inventory = json.dumps(row).encode()
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            with self.assertRaises(PermissionError):
                SpeechBackground(SimpleNamespace(part="cal"), sha(inventory), path)
            (path / "vox.jsonl").write_bytes(inventory)
            bank = SpeechBackground(
                SimpleNamespace(base=path, part="test", record=lambda x: None), sha(inventory), path
            )
            bank.store("a", data)
            x, (key, start) = bank.draw(np.random.default_rng(42), 400)
            self.assertEqual(key, "a")
            np.testing.assert_array_equal(x, np.arange(start, start + 400))
            with self.assertRaises(ValueError):
                bank.store("a", data[:-2])

    def test_proxy(self):
        rows = [
            dict(id=i, lang=lang, group=i, answers={"a": dict(events=[]), "b": dict(events=[])})
            for i, lang in enumerate(["cs", "sk", "en", "de"])
        ]
        result = selection_proxy(rows, rows[::-1], ["a", "b"])
        self.assertEqual(result["groups_by_bucket"], {"cs+sk": 2, "en": 1, "other": 1})
        self.assertEqual(result["paired_se"], [0, 0])
        self.assertEqual(result["within_one_se"], [True, True])
        with self.assertRaises(ValueError):
            selection_proxy(rows, rows[:-1], ["a", "b"])

    def test_held_counts(self):
        rows = [dict(samples=100, text="word", answers={"a": dict(events=[])})]
        result = panel_report(rows, ["a"], "similar", held=True)
        self.assertEqual(set(result), {"n", "events", "files", "texts"})

    def test_renderer_hash(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "speech.py"
            with patch("score.renderer", return_value=[path]):
                path.write_bytes(b"one")
                before = implementation(True)
                path.write_bytes(b"two")
                self.assertNotEqual(before, implementation(True))

    def test_preflight_fails_before_ledger(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            base = root / "run/bench"
            base.mkdir(parents=True)
            directory = base / "run"
            metadata = b'{"partition":"test"}'
            with patch("preflight.dependencies") as deps:
                with self.assertRaises(FileNotFoundError):
                    preflight(root, "test", {}, directory, metadata, False, {}, {})
                deps.assert_called_once()
            split = json.dumps(
                dict(
                    id="a",
                    lang="cs",
                    ext=".ogg",
                    quarantine=[],
                    partition="test",
                    source_sha256="b",
                )
            ).encode()
            (base / "split.jsonl").write_bytes(split)
            folder = root / "dl/nabu/cs"
            folder.mkdir(parents=True)
            (folder / "a.ogg").write_bytes(b"wrong")
            with patch("preflight.SPLIT", sha(split)):
                with self.assertRaisesRegex(ValueError, "source changed"):
                    inventory(root, "test", {})
            directory.mkdir()
            with self.assertRaises(PermissionError):
                check_run(directory, metadata, False)
            self.assertFalse((base / "access.jsonl").exists())

    def test_preflight_scratch_and_voice(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            (path / "run/bench").mkdir(parents=True)
            folder = path / "dl/nabu/cs"
            folder.mkdir(parents=True)
            (folder / "a.ogg").write_bytes(b"input")
            (path / "dl/astra").mkdir()
            row = dict(
                id="a",
                partition="cal",
                lang="cs",
                ext=".ogg",
                quarantine=[],
                source_sha256=sha(b"input"),
            )
            data = json.dumps(row).encode()
            (path / "run/bench/split.jsonl").write_bytes(data)
            from parliament import REVISION

            catalog = json.dumps(dict(sha=REVISION, siblings=[])).encode()
            (path / "dl/astra/vox").write_bytes(catalog)
            with (
                patch("preflight.SPLIT", sha(data)),
                patch("preflight.parliament.META", sha(catalog)),
                patch("preflight.shutil.disk_usage", return_value=SimpleNamespace(free=0)),
                self.assertRaises(OSError),
            ):
                inventory(path, "cal", dict(exposures={}))
            from held import voice_files

            with self.assertRaises(FileNotFoundError):
                voice_files(path, dict(command_voice=str(path / "missing.onnx")))
            self.assertFalse((path / "run/bench/access.jsonl").exists())

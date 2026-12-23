# SPDX-License-Identifier: MIT OR Apache-2.0
import copy
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tests import fake, fixture

fixture.needs("numpy")

import numpy as np

from wwt import harness, manifest, recipe, train, verify
from wwt.audio import generator
from wwt.bank import Writer
from wwt.common import HERE, Refused, dump_json, sha256

RATE = fixture.RATE


class Folder(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)


class Importer(Folder):
    def trainer(self, files):
        (self.folder / "trainer" / "microwakeword").mkdir(parents=True, exist_ok=True)
        listed = []
        for name, text in files.items():
            (self.folder / "trainer" / name).write_text(text)
            listed.append(
                {"name": name, "size": len(text), "sha256": sha256(text.encode())}
            )
        return {"files": listed}

    def load(self, trainer, name):
        finder = train.Pinned(trainer, self.folder)
        sys.meta_path.insert(0, finder)
        self.addCleanup(sys.meta_path.remove, finder)
        for known in [key for key in sys.modules if key.startswith("microwakeword")]:
            del sys.modules[known]
        return __import__(name, fromlist=["x"])

    def test_a_pinned_module(self):
        trainer = self.trainer({"microwakeword/one.py": "value = 7\n"})
        path = self.folder / "trainer" / "microwakeword" / "one.py"
        module = self.load(trainer, "microwakeword.one")
        self.assertEqual(module.value, 7)
        self.assertNotIn(str(path), str(module.__spec__))

    def test_a_module_that_changed(self):
        trainer = self.trainer({"microwakeword/one.py": "value = 7\n"})
        path = self.folder / "trainer" / "microwakeword" / "one.py"
        path.write_text("value = 8\n")
        with self.assertRaisesRegex(Refused, "SHA-256"):
            train.Pinned(trainer, self.folder)

    def test_a_module_that_is_not_pinned(self):
        text = "import microwakeword.two\n"
        trainer = self.trainer({"microwakeword/one.py": text})
        path = self.folder / "trainer" / "microwakeword" / "two.py"
        path.write_text("raise SystemExit\n")
        with self.assertRaisesRegex(Refused, "microwakeword.two, which is not pinned"):
            self.load(trainer, "microwakeword.one")


class Processor(Folder):
    def test_the_pin(self):
        code = (
            "import json, os, sys; sys.path.insert(0, sys.argv[1])\n"
            "from wwt import train\n"
            "allowed = min(os.sched_getaffinity(0)); host = train.pin()\n"
            "assert host == train.processor(allowed)\n"
            "print(json.dumps([sorted(os.sched_getaffinity(0)), allowed, host]))\n"
        )
        told = subprocess.run(
            [sys.executable, "-I", "-c", code, str(HERE)],
            capture_output=True,
            text=True,
            check=True,
        )
        cores, allowed, host = json.loads(told.stdout)
        self.assertEqual(cores, [allowed])
        self.assertEqual(sorted(host), ["caches", "model"])

    def test_the_facts_of_a_processor(self):
        info = self.folder / "cpuinfo"
        info.write_text("processor: 0\nmodel name: A\n\nprocessor: 1\nmodel name: B\n")
        for name, kind in (("index0", "Data"), ("index1", "Unified")):
            cache = self.folder / "cpu1" / "cache" / name
            cache.mkdir(parents=True)
            for part, value in (("level", "1"), ("type", kind), ("size", "32K")):
                (cache / part).write_text(value + "\n")
        (cache / "size").unlink()
        self.assertEqual(
            train.processor(1, info, self.folder),
            {"model": "B", "caches": {"L1 Data": "32K"}},
        )
        unknown = {"model": "unknown", "caches": {}}
        self.assertEqual(train.processor(2, info, self.folder), unknown)

    def test_training_pins_itself(self):
        class Stop(Exception):
            pass

        (self.folder / "prepared").mkdir()
        facts = {"manifest": manifest.digest({})}
        (self.folder / "prepared" / "prepared.json").write_text(dump_json(facts))
        order = []
        with (
            mock.patch.object(train, "pinned_packages", order.append),
            mock.patch.object(train, "pin", lambda: order.append("pin")),
            mock.patch.object(train, "load_tensorflow", side_effect=Stop),
            self.assertRaises(Stop),
        ):
            train.run({}, {}, {"seed": 1, "training": {}}, self.folder)
        self.assertEqual(order, ["train.txt", "pin"])


class Sampling(Folder):
    def bank(self, kind, items):
        writer = Writer(self.folder, f"features-{kind}", 80)
        for value, length, facts in items:
            writer.add(np.full((length, 40), value, "<u2").tobytes(), **facts)
        writer.close()

    def test_the_windows_of_a_phrase(self):
        rows = np.arange(300, dtype="<u2").repeat(40)
        writer = Writer(self.folder, "features-positive", 80)
        writer.add(rows.tobytes(), end=250)
        writer.add(rows[: 60 * 40].tobytes(), end=50)
        writer.close()
        windows = train.Windows(self.folder, "positive", 100, 20)
        self.assertEqual(len(windows.starts), 1)
        taken = windows.take(generator("windows"), 500)
        self.assertEqual(taken.shape, (500, 100, 40))
        last = taken[:, -1, 0]
        self.assertEqual((last.min(), last.max()), (249, 269))

    def test_the_windows_of_a_stream(self):
        self.bank("noise", [(1, 100, {}), (2, 50, {}), (3, 199, {})])
        windows = train.Windows(self.folder, "noise", 100, 20)
        taken = windows.take(generator("stream"), 4000)
        self.assertEqual(set(np.unique(taken)), {1, 3})
        self.assertTrue((taken == taken[:, :1, :1]).all())
        self.assertAlmostEqual((taken[:, 0, 0] == 1).mean(), 1 / 101, 2)

    def test_a_batch(self):
        for value, kind in enumerate(("positive", *recipe.NEGATIVES), 1):
            self.bank(kind, [(value, 200, {})])
        plan = {
            "mix": {
                "positive": 1,
                "near_miss": 1,
                "speech": 1,
                "keywords": 0,
                "noise": 1,
            },
            "end_jitter_frames": 5,
            "negative_weight": 3,
        }
        sampler = train.Sampler(self.folder, plan, 100)
        samples, labels, weights = sampler.batch(generator("batch"), 42)
        self.assertEqual(samples.shape, (42, 100, 40))
        marked = samples[:, 0, 0] == train.SCALE
        self.assertEqual(labels.tolist(), marked.astype(float).tolist())
        self.assertIn(labels.sum(), (10, 11))
        self.assertAlmostEqual(weights.mean(), 1, 5)
        self.assertAlmostEqual(weights.max() / weights.min(), 3, 4)


def phrase(first, second, at):
    lead = fixture.silence(2.2)
    return lead + fake.tone(first + at, 0.3) + fake.tone(second + at, 0.3)


def clips(kind, count, offset, tail):
    rng = generator("clips", kind, offset)
    result = []
    for number in range(count):
        at = int(rng.integers(-40, 40))
        if kind == "positive":
            data = phrase(500, 1500, at)
        elif kind == "near_miss":
            data = phrase(1500, 500, at)
        elif kind == "noise":
            data = fixture.noise(4, 3000, offset + number)
        else:
            tones = rng.integers(200, 3000, 12)
            data = b"".join(fake.tone(int(value), 0.3) for value in tones)
        facts = {}
        if kind in ("positive", "near_miss"):
            size = len(data) // 2
            facts = {"start": round(2.2 * RATE), "end": size, "text": kind}
            data += fixture.silence(tail)
        hiss = np.frombuffer(fixture.noise(len(data) / 2 / RATE, 60, number), "<i2")
        mixed = np.frombuffer(data, "<i2").astype(int) + hiss
        data = np.clip(mixed, -32768, 32767).astype("<i2").tobytes()
        result.append((data, facts))
    return result


class Pipeline(Folder):
    def setUp(self):
        super().setUp()
        fixture.needs("tensorflow", "trainer")
        self.binary = fixture.binary()
        self.work = self.folder / "work"
        (self.work / "prepared").mkdir(parents=True)
        shutil.copytree(fixture.trainer(), self.work / "trainer")
        corpora = manifest.load_manifest()
        plan = copy.deepcopy(recipe.load_recipe(recipe.RECIPE, corpora))
        plan["model"] = {"name": "two_tones", "phrase": "Two tones"}
        plan["training"] |= {
            "batch": 64,
            "phases": [{"steps": 250, "rate": 0.002}],
            "average": 0.95,
            "check_every": 50,
            "negative_weight": 5,
        }
        plan["cutoffs"] = [128, 166, 204]
        plan["budgets"]["real_time_factor"] = 1
        plan["acceptance"]["false_accepts_per_hour"] = 100
        plan["acceptance"]["noise_accepts_per_hour"] = 100
        plan["selection"]["false_accepts_per_hour"] = 100
        self.recipe = self.folder / "recipe.json"
        self.recipe.write_text(dump_json(plan))
        self.prepared(corpora)

    def prepared(self, corpora):
        folder, banks = self.work / "prepared", {}
        for kind in ("positive", *recipe.NEGATIVES):
            writer = Writer(folder, f"features-{kind}", 80)
            made = clips(kind, 60, 0, 0.5)
            rows = harness.features(self.binary, [data for data, _ in made])
            for row, (_, facts) in zip(rows, made, strict=True):
                if facts:
                    facts = {"end": (facts["end"] - 480) // 160}
                writer.add(row, **facts)
            banks[f"features-{kind}"] = writer.close()
        for offset, split in ((1000, "validate"), (2000, "test")):
            for kind in verify.KINDS:
                name = verify.bank_name(split, kind)
                writer = Writer(folder, name, 2)
                for data, facts in clips(kind, 20, offset, 1.5):
                    writer.add(data, **facts)
                banks[name] = writer.close()
        first = corpora["corpora"][0]
        result = {
            "schema": 1,
            "manifest": manifest.digest(corpora),
            "requirements": "5" * 64,
            "banks": banks,
            "used": {
                first["id"]: {
                    "files": [first["files"][0]["name"]],
                    "use": ["train", "validate", "test"],
                    "item_licenses": {},
                }
            },
        }
        result["digest"] = manifest.digest(result)
        (folder / "prepared.json").write_text(dump_json(result))

    def command(self, *arguments, good=True):
        result = subprocess.run(
            [sys.executable, "-I", str(HERE / "run.py"), *map(str, arguments)],
            capture_output=True,
            text=True,
            env=os.environ | {"WWT_HARNESS": self.binary},
            check=False,
        )
        self.assertEqual(result.returncode == 0, good, result.stderr[-3000:])
        return result.stdout if good else result.stderr

    def train(self):
        plan = ("--recipe", self.recipe, "--work", self.work)
        told = self.command("train", *plan)
        model = (self.work / "model" / "model.tflite").read_bytes()
        digest = hashlib.sha256(model).hexdigest()
        self.assertEqual(told, f"model {digest}\n")
        return digest

    def test_from_the_training_to_the_image(self):
        digest = self.train()
        training = (self.work / "model" / "training.json").read_text()
        self.assertEqual(self.train(), digest)
        self.assertEqual((self.work / "model" / "training.json").read_text(), training)
        plan = ("--recipe", self.recipe, "--work", self.work)
        bundle, target = self.folder / "bundle", self.folder / "target"
        self.command("bundle", *plan, bundle, good=False)
        self.command("verify", *plan)
        report = verify.load_report(self.work / "model" / "report.json")
        self.assertEqual(report["test"]["positive"]["missed"], 0)
        self.assertEqual(report["test"]["near_miss"]["accepted"], 0)
        self.command("bundle", *plan, bundle)
        self.command("install", bundle, target)
        self.assertIn(f"sha256={digest}\n", (target / "PIN").read_text())
        told = json.loads((target / "PROVENANCE.json").read_text())
        training = json.loads(training)
        self.assertEqual(told["inputs"]["recipe"], training["recipe"])
        self.assertEqual(told["inputs"]["processor"], training["processor"])

    def test_features_that_changed(self):
        writer = Writer(self.work / "prepared", "features-noise", 80)
        writer.add(bytes(80 * 300))
        writer.close()
        plan = ("--recipe", self.recipe, "--work", self.work)
        told = self.command("train", *plan, good=False)
        self.assertIn("features-noise is not the one of the prepared data", told)

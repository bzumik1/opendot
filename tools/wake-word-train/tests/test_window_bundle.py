# SPDX-License-Identifier: MIT OR Apache-2.0
import copy
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from tests import fixture, test_window
from wwt import bundle, manifest, window
from wwt.common import Refused, dump_json, sha256

LICENCE = b"The licence text\n"
TOOL = Path(__file__).resolve().parent.parent / "run.py"


class WindowBundle(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.source = self.folder / "source"
        self.source.mkdir()
        self.output = self.folder / "bundle"
        self.target = self.folder / "target"
        self.trainer = manifest.load_trainer()
        for file in self.trainer["files"]:
            if file["name"] == "LICENSE":
                file |= {"size": len(LICENCE), "sha256": sha256(LICENCE)}
        self.model = test_window.Model("T").encode()
        digest = sha256(self.model)
        self.training = {
            "model_sha256": digest,
            "name": "okay_nabu",
            "phrase": "Okay Nabu",
            "recipe": "1" * 64,
            "code": "2" * 64,
            "data": "3" * 64,
            "requirements": "4" * 64,
            "seed": 26001226,
            "processor": {"model": "A processor", "caches": {"L1 Data": "32K"}},
        }
        self.report = {
            "schema": 2,
            "model_sha256": digest,
            "split": "5" * 64,
            "score": "6" * 64,
            "cutoff": 230,
            "paired": 170,
            "unpaired": None,
            "limits": dict(bundle.LIMITS),
            "passed": True,
        }
        known = manifest.load_manifest()["corpora"]
        speech = next(c for c in known if c["kind"] == "speech" and "per_item" not in c)
        used = {"files": [f["name"] for f in speech["files"]], "use": ["calibrate"]}
        self.corpora = [bundle.describe(speech, used)]

    def pack(self):
        (self.source / "model.tflite").write_bytes(self.model)
        (self.source / "LICENSE").write_bytes(LICENCE)
        for name in ("training", "report", "corpora"):
            (self.source / f"{name}.json").write_text(dump_json(getattr(self, name)))
        return bundle.pack(self.source, self.output, self.trainer)

    def refused(self, reason):
        with self.assertRaisesRegex(Refused, reason):
            self.pack()
        self.assertFalse(self.output.exists())

    def test_a_bundle_and_its_installation(self):
        digest = self.pack()
        self.assertEqual(
            sorted(os.listdir(self.output)),
            ["LICENSE", "NOTICE", "model.tflite", "provenance.json"],
        )
        bundle.install(self.output, self.target, self.trainer)
        pin = f"sha256={digest}\nname=okay_nabu\nphrase=Okay Nabu\ncutoff=230\n"
        self.assertEqual((self.target / "PIN").read_text(), pin + "paired=170\n")
        self.assertEqual((self.target / "local.tflite").read_bytes(), self.model)
        told = json.loads((self.target / "PROVENANCE.json").read_text())
        self.assertEqual(told["contract"], window.inspect(self.model))
        notice = (self.target / "NOTICE").read_text()
        self.assertIn(self.corpora[0]["attribution"], notice)
        self.assertIn("used to: calibrate", notice)
        self.assertNotIn("microWakeWord", notice)

    def test_a_model_without_a_paired_cutoff(self):
        self.report |= {"paired": None, "unpaired": "It was no better."}
        self.pack()
        bundle.install(self.output, self.target, self.trainer)
        self.assertNotIn("paired", (self.target / "PIN").read_text())
        self.output = self.folder / "other"
        for reason in (None, "", "two\nlines", "x" * 501, 1):
            self.report["unpaired"] = reason
            with self.subTest(reason):
                self.refused("why there is no paired")

    def test_cutoffs_at_and_over_the_edge(self):
        for cutoff, paired in ((128, 64), (254, 254), (200, 200)):
            self.report |= {"cutoff": cutoff, "paired": paired}
            with self.subTest((cutoff, paired)):
                self.pack()
                bundle.install(self.output, self.target, self.trainer)
        for name in ("LICENSE", "NOTICE", "model.tflite", "provenance.json"):
            (self.output / name).unlink()
        self.output.rmdir()
        for cutoff, paired, reason in (
            (127, 100, "the cutoff is out"),
            (255, 100, "the cutoff is out"),
            (230.0, 100, "the cutoff is out"),
            (None, 100, "the cutoff is out"),
            (200, 63, "the paired cutoff is out"),
            (200, 201, "the paired cutoff is out"),
            (200, True, "the paired cutoff is out"),
        ):
            self.report |= {"cutoff": cutoff, "paired": paired}
            with self.subTest((cutoff, paired)):
                self.refused(reason)

    def test_a_model_over_a_limit(self):
        for name, limit in bundle.LIMITS.items():
            self.report["limits"] = bundle.LIMITS | {name: limit * 1.001}
            with self.subTest(name):
                self.refused("did not keep the limits")
            for value in (None, True, "0", -1):
                self.report["limits"] = bundle.LIMITS | {name: value}
                with self.subTest((name, value)):
                    self.refused(f"the report has no {name}")
            self.report["limits"] = {
                key: value for key, value in bundle.LIMITS.items() if key != name
            }
            with self.subTest(f"without {name}"):
                self.refused("the limits of the report")

    def test_a_report_that_does_not_fit(self):
        for change, reason in (
            ({"passed": False}, "did not pass"),
            ({"passed": 1}, "did not pass"),
            ({"schema": 1}, "another schema"),
            ({"model_sha256": "0" * 64}, "another model"),
            ({"split": ""}, "no digest of split"),
            ({"score": None}, "no digest of score"),
            ({"unpaired": "A reason."}, "a reason for none"),
            ({"more": 1}, "the report"),
        ):
            whole = self.report
            self.report = whole | change
            with self.subTest(change):
                self.refused(reason)
            self.report = whole

    def test_a_training_that_does_not_fit(self):
        for change, reason in (
            ({"model_sha256": "0" * 64}, "made another model"),
            ({"name": "../x"}, "unsafe name"),
            ({"phrase": "a\nb"}, "unsafe phrase"),
            ({"seed": -1}, "wrong seed"),
            ({"code": "x"}, "no digest of code"),
            ({"data": "x"}, "no digest of data"),
            ({"recipe": "x"}, "no digest of recipe"),
            ({"requirements": "x"}, "no digest of requirements"),
            ({"processor": {}}, "the processor"),
            ({"more": 1}, "the training"),
        ):
            whole = self.training
            self.training = whole | change
            with self.subTest(change):
                self.refused(reason)
            self.training = whole

    def test_corpora_that_are_refused(self):
        good = self.corpora[0]
        for corpora, reason in (
            ([], "lists no corpora"),
            ([good, good], "listed twice"),
            ([good | {"license": "CC-BY-NC-4.0"}], "is non-commercial: "),
            ([good | {"non_commercial": True}], "is non-commercial"),
            ([good | {"use": []}], "what it was used for"),
            ([good | {"use": ["validate"]}], "what it was used for"),
        ):
            self.corpora = corpora
            with self.subTest(reason):
                self.refused(reason)

    def test_another_model_or_licence(self):
        streaming = fixture.loudness_model()
        self.training["model_sha256"] = sha256(streaming)
        self.model = streaming
        self.refused("")
        self.model = test_window.Model("T").encode()
        self.training["model_sha256"] = sha256(self.model)
        for file in self.trainer["files"]:
            if file["name"] == "LICENSE":
                file["sha256"] = "0" * 64
        self.refused("licence text")

    def test_an_installed_bundle_is_checked_again(self):
        self.pack()
        path = self.output / "provenance.json"
        whole = json.loads(path.read_text())
        for part, change, reason in (
            (("schema",), 1, "the model input"),
            (("schema",), 3, "the model input"),
            (("kind",), "stock", "not hold a local model"),
            (("contract", "design"), "T-L", "describes another model"),
            (("models", 0, "cutoff"), 229, "another cutoff"),
            (("models", 0, "paired"), 171, "another paired"),
            (("models", 0, "paired"), None, "another paired"),
            (("models", 0, "file"), "x", "another file name"),
            (("models", 0, "license"), "MIT", "is not under"),
            (("models", 0, "sha256"), "0" * 64, "its SHA-256"),
            (("license_file", "sha256"), "0" * 64, "another licence text"),
            (("training_corpus", "statement"), "x", "another statement"),
            (("models", 0, "phrase"), "Okay", "the NOTICE"),
        ):
            told = copy.deepcopy(whole)
            place = told
            for step in part[:-1]:
                place = place[step]
            place[part[-1]] = change
            path.write_text(dump_json(told))
            with self.subTest(part), self.assertRaisesRegex(Refused, reason):
                bundle.install(self.output, self.target, self.trainer)
            self.assertFalse(self.target.exists())

    def test_the_command(self):
        done = subprocess.run(
            [sys.executable, "-I", TOOL, "pack", self.source, self.output],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(done.returncode, 1)
        self.assertRegex(done.stderr, "^wake-word-train: .*model.tflite")
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()

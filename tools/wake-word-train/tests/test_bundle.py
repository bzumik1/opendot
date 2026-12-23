# SPDX-License-Identifier: MIT OR Apache-2.0
import copy
import json
import os
import tempfile
import unittest
from pathlib import Path

from tests import fixture
from wwt import bundle, contract, licences, manifest, recipe
from wwt.common import Refused, dump_json, sha256

LICENCE = b"The licence text\n"


class Bundle(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.manifest = manifest.load_manifest()
        self.recipe = recipe.load_recipe(recipe.RECIPE, self.manifest)
        self.trainer = manifest.load_trainer()
        for file in self.trainer["files"]:
            if file["name"] == "LICENSE":
                file |= {"size": len(LICENCE), "sha256": sha256(LICENCE)}
        self.model = fixture.loudness_model()
        self.work = self.folder / "work"
        for name in ("trainer", "model", "prepared"):
            (self.work / name).mkdir(parents=True)
        (self.work / "trainer" / "LICENSE").write_bytes(LICENCE)
        (self.work / "model" / "model.tflite").write_bytes(self.model)
        speech = self.manifest["corpora"][0]
        items = next(c for c in self.manifest["corpora"] if "per_item" in c)
        voice = next(c for c in self.manifest["corpora"] if c["kind"] == "voice")
        self.prepared = {
            "digest": "1" * 64,
            "requirements": "7" * 64,
            "banks": {"verify-test-noise": {"sha256": "2" * 64}},
            "used": {
                corpus["id"]: {
                    "files": [file["name"] for file in corpus["files"]],
                    "use": ["train"],
                    "item_licenses": {"CC0-1.0": 3} if corpus is items else {},
                }
                for corpus in (speech, items, voice)
            },
        }
        digest = sha256(self.model)
        self.training = {
            "model_sha256": digest,
            "manifest": manifest.digest(self.manifest),
            "recipe": manifest.digest(self.recipe),
            "trainer": manifest.digest(self.trainer),
            "prepared": "1" * 64,
            "requirements": "8" * 64,
            "processor": {"model": "A processor", "caches": {"L1 Data": "32K"}},
        }
        self.report = {
            "schema": 1,
            "model_sha256": digest,
            "recipe": manifest.digest(self.recipe),
            "cutoff": 204,
            "contract": contract.inspect(self.model),
            "detector_bytes": 1,
            "banks": {"test": {"noise": "2" * 64}},
            "validate": {
                str(value): self.result(abs(value - 204) / 1000)
                for value in self.recipe["cutoffs"]
            },
            "test": {},
            "checks": {},
            "passed": True,
            "timing": {},
        }
        self.output = self.folder / "bundle"
        self.target = self.folder / "target"

    def result(self, missed):
        return {
            "positive": {
                "false_rejects": missed,
                "stray_share": 0.0,
                "latency_ms": {"p95": 1.0},
            },
            "near_miss": {"near_miss_accepts": 0.0},
            "noise": {"false_accepts_per_hour": 0.0},
            "negative": {"false_accepts_per_hour": 0.0},
        }

    def make(self):
        for path, value in (
            ("prepared/prepared.json", self.prepared),
            ("model/training.json", self.training),
            ("model/report.json", self.report),
        ):
            (self.work / path).write_text(dump_json(value))
        return bundle.make(
            self.work, self.output, self.manifest, self.trainer, self.recipe
        )

    def refused(self, reason):
        with self.assertRaisesRegex(Refused, reason):
            self.make()
        self.assertFalse(self.output.exists())

    def test_a_damaged_validation(self):
        whole = self.report["validate"]
        self.report["validate"] = dict(list(whole.items())[1:])
        self.refused("did not choose the cutoff on the validation set")
        for value in ({}, None, self.result("0")):
            self.report["validate"] = whole | {"204": value}
            self.refused("a damaged validation")
        noisy = self.result(0.0) | {"noise": {"false_accepts_per_hour": 9.0}}
        self.report["validate"] = dict.fromkeys(whole, noisy)
        self.refused("no cutoff is within the limits")

    def test_the_processor_in_the_bundle(self):
        self.make()
        told = json.loads((self.output / "provenance.json").read_text())
        self.assertEqual(told["inputs"]["processor"], self.training["processor"])
        for host in (
            {"model": "x" * 129, "caches": {}},
            {"model": "x\n", "caches": {}},
            {"model": "x", "caches": {"L1": 32}},
            {"model": "x", "caches": {str(value): "x" for value in range(17)}},
        ):
            changed = copy.deepcopy(told)
            changed["inputs"]["processor"] = host
            with self.assertRaisesRegex(Refused, "a damaged processor"):
                bundle.check_provenance(changed, sha256(self.model), self.trainer)

    def test_a_bundle_and_its_installation(self):
        digest = self.make()
        self.assertEqual(
            sorted(os.listdir(self.output)),
            ["LICENSE", "NOTICE", "model.tflite", "provenance.json"],
        )
        bundle.install(self.output, self.target, self.trainer)
        self.assertEqual(
            sorted(os.listdir(self.target)),
            ["LICENSE", "NOTICE", "PIN", "PROVENANCE.json", "local.tflite"],
        )
        self.assertEqual((self.target / "local.tflite").read_bytes(), self.model)
        self.assertEqual((self.target / "LICENSE").read_bytes(), LICENCE)
        model = self.recipe["model"]
        self.assertEqual(
            (self.target / "PIN").read_text(),
            f"sha256={digest}\nname={model['name']}\n"
            f"phrase={model['phrase']}\ncutoff=204\n",
        )
        installed = json.loads((self.target / "PROVENANCE.json").read_text())
        self.assertIs(installed["training_corpus"]["non_commercial"], False)
        self.assertEqual(installed["models"][0]["sha256"], digest)

    def test_the_notice_names_every_work(self):
        self.make()
        notice = (self.output / "NOTICE").read_text()
        for name in self.prepared["used"]:
            corpus = manifest.by_id(self.manifest)[name]
            self.assertIn(corpus["attribution"], notice)
            for source in corpus["derived_from"]:
                self.assertIn(source["title"], notice)
                self.assertIn(source["attribution"], notice)
        for licence in ("CC-BY-4.0", "CC0-1.0"):
            self.assertIn(licences.LICENCE_TEXTS[licence], notice)
        self.assertIn(f"3 under {licences.LICENCE_TEXTS['CC0-1.0']}", notice)
        self.assertIn("used to: train", notice)

    def test_two_bundles_are_the_same(self):
        self.make()
        first = {path.name: path.read_bytes() for path in self.output.iterdir()}
        self.output = self.folder / "again"
        self.make()
        self.assertEqual(
            first, {path.name: path.read_bytes() for path in self.output.iterdir()}
        )

    def test_a_model_that_did_not_pass(self):
        self.report["passed"] = False
        self.refused("did not pass")

    def test_a_report_about_another_model(self):
        self.report["model_sha256"] = "3" * 64
        self.refused("another model")

    def test_a_cutoff_that_somebody_picked(self):
        self.report["cutoff"] = 217
        self.refused("not the one that the validation set gives")
        self.report["validate"] = {}
        self.refused("did not choose the cutoff on the validation set")

    def test_a_report_with_another_recipe(self):
        self.report["recipe"] = "3" * 64
        self.refused("the report used another recipe")

    def test_a_report_about_other_data(self):
        self.report["banks"]["test"]["noise"] = "3" * 64
        self.refused("the report used another verify-test-noise")

    def test_inputs_that_changed_after_the_training(self):
        for name in ("manifest", "recipe", "trainer", "prepared"):
            with self.subTest(name):
                kept = self.training[name]
                self.training[name] = "4" * 64
                self.refused("changed after the training")
                self.training[name] = kept

    def installed(self, change):
        provenance = json.loads((self.output / "provenance.json").read_text())
        change(provenance)
        (self.output / "provenance.json").write_text(dump_json(provenance))
        bundle.install(self.output, self.target, self.trainer)

    def test_bundles_that_are_refused(self):
        def corpus(value):
            return value["training_corpus"]["corpora"][0]

        def items(value):
            corpora = value["training_corpus"]["corpora"]
            return next(entry for entry in corpora if "item_licenses" in entry)

        def voice(value):
            corpora = value["training_corpus"]["corpora"]
            return next(entry for entry in corpora if entry["kind"] == "voice")

        noise = {
            "title": "WHAM! noise",
            "license": "CC-BY-4.0",
            "url": "https://example.org/x",
            "attribution": "Somebody",
        }
        cases = {
            "is non-commercial: 'CC-BY-NC-4.0'": lambda v: corpus(v).update(
                license="CC-BY-NC-4.0"
            ),
            "forbids derivatives": lambda v: corpus(v).update(license="CC-BY-ND-4.0"),
            "missing or unknown": lambda v: corpus(v).update(license="unknown"),
            "is non-commercial$": lambda v: corpus(v).update(non_commercial=True),
            "training corpus is non": lambda v: v["training_corpus"].update(
                non_commercial=True
            ),
            "names the rejected source": lambda v: corpus(v).update(
                derived_from=[noise]
            ),
            "a licence for each item": lambda v: items(v).pop("item_licenses"),
            "names no item licence": lambda v: items(v).update(item_licenses={}),
            "does not name its base voice": lambda v: voice(v).pop("base_voice"),
            "lists no corpora": lambda v: v["training_corpus"].update(corpora=[]),
            "another statement": lambda v: v["training_corpus"].update(statement="x"),
            "have its SHA-256": lambda v: v["models"][0].update(sha256="5" * 64),
            "is not under Apache-2.0": lambda v: v["models"][0].update(license="MIT"),
            "cutoff is out of range": lambda v: v["models"][0].update(cutoff=10),
            "another cutoff": lambda v: v["models"][0].update(cutoff=201),
            "unsafe phrase": lambda v: v["models"][0].update(phrase="a\nb"),
            "unsafe name": lambda v: v["models"][0].update(name="a b"),
            "another file name": lambda v: v["models"][0].update(file="../x"),
            "not hold a local": lambda v: v.update(kind="stock"),
            "did not pass": lambda v: v["report"].update(passed=False),
            "another licence text": lambda v: v["license_file"].update(sha256="6" * 64),
            "no digest of recipe": lambda v: v["inputs"].update(recipe="x"),
            "no digest of train.txt": lambda v: v["inputs"]["requirements"].update(
                {"train.txt": "x"}
            ),
            "used another recipe": lambda v: v["report"].update(recipe="9" * 64),
            "not chosen on the validation": lambda v: v["report"].update(validate={}),
            "unknown key": lambda v: v.update(extra=1),
        }
        for reason, change in cases.items():
            with self.subTest(reason):
                self.make()
                with self.assertRaisesRegex(Refused, reason):
                    self.installed(change)
                self.assertFalse(self.target.exists())

    def test_files_that_were_exchanged(self):
        other = fixture.loudness_model(threshold=7.0)
        cases = (
            ("model.tflite", other, "have its SHA-256"),
            ("model.tflite", b"x" * 100, "not a TensorFlow Lite file"),
            ("LICENSE", b"MIT", "pinned SHA-256"),
            ("NOTICE", b"nothing", "does not fit its provenance"),
            ("provenance.json", b"{", "not valid JSON"),
        )
        for name, data, reason in cases:
            with self.subTest(name):
                self.make()
                (self.output / name).write_bytes(data)
                with self.assertRaisesRegex(Refused, reason):
                    bundle.install(self.output, self.target, self.trainer)
                self.assertFalse(self.target.exists())

    def test_a_link_in_a_bundle(self):
        self.make()
        (self.output / "NOTICE").unlink()
        (self.output / "NOTICE").symlink_to("/etc/hostname")
        with self.assertRaisesRegex(Refused, "cannot open NOTICE"):
            bundle.install(self.output, self.target, self.trainer)

    def test_a_link_in_the_target(self):
        self.make()
        self.target.mkdir()
        kept = self.folder / "kept"
        kept.write_text("kept")
        for name in ("local.tflite", "PIN", "PROVENANCE.json"):
            (self.target / name).symlink_to(kept)
        bundle.install(self.output, self.target, self.trainer)
        self.assertEqual(kept.read_text(), "kept")

    def test_the_corpora_added_to_the_rejected_list_later(self):
        self.make()
        provenance = json.loads((self.output / "provenance.json").read_text())
        name = provenance["training_corpus"]["corpora"][0]["title"]
        with self.assertRaisesRegex(Refused, "names the rejected source"):
            bundle.check_provenance(
                copy.deepcopy(provenance), sha256(self.model), self.trainer, [name]
            )

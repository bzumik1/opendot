# SPDX-License-Identifier: MIT OR Apache-2.0
import copy
import io
import json
import shutil
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from unittest import mock

from tests import fake, fixture

fixture.needs("numpy", "soundfile")

from wwt import prepare
from wwt.bank import Bank, Writer
from wwt.common import HERE, Refused


class Prepare(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = fixture.binary()
        cls.manifest = fake.corpora()
        cls.recipe = fake.plan(cls.manifest)
        folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(folder.cleanup)
        cls.folder = Path(folder.name)
        cls.works = [cls.folder / "one", cls.folder / "two"]
        cls.digests = []
        for work, jobs in zip(cls.works, (1, 3), strict=True):
            fake.write(work)
            cls.digests.append(cls.prepare(work, jobs)[0])

    @classmethod
    def prepare(cls, work, jobs=2, manifest=None, **changes):
        told = io.StringIO()
        plan = cls.recipe | changes
        with (
            mock.patch.object(prepare, "speak_chunk", fake.speak_chunk),
            redirect_stderr(told),
        ):
            digest = prepare.run(manifest or cls.manifest, plan, work, cls.binary, jobs)
        return digest, told.getvalue()

    def facts(self):
        return json.loads((self.works[0] / "prepared" / "prepared.json").read_text())

    def bank(self, name):
        bank = Bank(self.works[0] / "prepared", name)
        self.addCleanup(bank.close)
        return bank

    def test_the_result_does_not_depend_on_the_processes(self):
        self.assertEqual(self.digests[0], self.digests[1])
        for path in sorted((self.works[0] / "prepared").iterdir()):
            other = self.works[1] / "prepared" / path.name
            self.assertEqual(path.read_bytes(), other.read_bytes(), path.name)

    def test_a_second_run_changes_nothing(self):
        digest, told = self.prepare(self.works[1])
        self.assertEqual((digest, told), (self.digests[1], ""))

    def voice(self, **changes):
        manifest = copy.deepcopy(self.manifest)
        voice = next(c for c in manifest["corpora"] if c["id"] == "a_voice")
        voice |= changes
        return manifest

    def test_a_new_text_of_the_manifest_keeps_the_banks(self):
        manifest = self.voice(attribution="Made by somebody else")
        digest, told = self.prepare(self.works[1], manifest=manifest)
        self.assertEqual(told, "")
        self.assertNotEqual(digest, self.digests[1])
        self.assertEqual(self.prepare(self.works[1])[0], self.digests[1])

    def test_a_voice_whose_card_says_something_else(self):
        work = self.folder / "card"
        fake.write(work)
        manifest = self.voice(base_voice="lessac")
        with self.assertRaisesRegex(Refused, "names the base voice none, not lessac"):
            self.prepare(work, manifest=manifest)

    def test_a_damaged_bank_is_made_again(self):
        path = self.works[1] / "prepared" / "rir-test.json"
        path.write_text(path.read_text().replace('"sha256": "', '"sha256": "0', 1))
        digest, told = self.prepare(self.works[1])
        self.assertEqual(digest, self.digests[1])
        self.assertEqual(told, "preparing rir for test\n")

    def test_a_bank_with_one_changed_byte_is_made_again(self):
        path = self.works[1] / "prepared" / "rir-test.bin"
        kept = path.read_bytes()
        path.write_bytes(bytes([kept[0] ^ 1]) + kept[1:])
        digest, told = self.prepare(self.works[1])
        self.assertEqual((digest, told), (self.digests[1], "preparing rir for test\n"))
        self.assertEqual(path.read_bytes(), kept)

    def test_a_bank_that_was_replaced_is_made_again(self):
        folder = self.works[1] / "prepared"
        kept = (folder / "rir-test.bin").read_bytes()
        writer = Writer(folder, "rir-test", 2)
        writer.add(b"ab")
        writer.close()
        digest, told = self.prepare(self.works[1])
        self.assertEqual((digest, told), (self.digests[1], "preparing rir for test\n"))
        self.assertEqual((folder / "rir-test.bin").read_bytes(), kept)

    def test_the_code_behind_each_stage(self):
        for stage, names in prepare.CODE.items():
            self.assertLessEqual({"common.py", "bank.py", "prepare.py"}, set(names))
            for name in names:
                self.assertTrue((HERE / "wwt" / name).is_file(), stage)

    def test_other_packages_make_everything_again(self):
        work = self.folder / "packages"
        shutil.copytree(self.works[1], work)
        with mock.patch.object(prepare, "pinned_packages", lambda _: "5" * 64):
            _, told = self.prepare(work)
        self.assertEqual(told.count("preparing"), 16)

    def test_other_code_makes_its_stages_again(self):
        work = self.folder / "code"
        shutil.copytree(self.works[1], work)
        changed = {**prepare.CODE, "rir": (*prepare.CODE["rir"], "speech.py")}
        with mock.patch.object(prepare, "CODE", changed):
            _, told = self.prepare(work)
        stages = {line.split()[1] for line in told.splitlines()}
        self.assertEqual(stages, {"rir", "scenes"})

    def test_another_seed_gives_other_data(self):
        work = self.folder / "seed"
        fake.write(work)
        digest, _ = self.prepare(work, seed=self.recipe["seed"] + 1)
        self.assertNotEqual(digest, self.digests[0])

    def test_a_corpus_that_changed(self):
        work = self.folder / "changed"
        fake.write(work)
        path = work / "corpora" / "a_noise" / "test.zip"
        path.write_bytes(path.read_bytes() + b"x")
        with self.assertRaisesRegex(Refused, "a_noise/test.zip is missing or does not"):
            self.prepare(work)

    def test_items_without_an_allowed_licence_are_left_out(self):
        corpus = next(c for c in self.manifest["corpora"] if c["id"] == "a_mixed")
        items = prepare.allowed_items(corpus, self.works[0])
        self.assertEqual(len(items), 40)
        self.assertFalse([name for name in items if int(name) % 3 == 0])
        used = self.facts()["used"]["a_mixed"]
        self.assertEqual(used["item_licenses"], {"CC0-1.0": 40})
        kept = sum(
            len(self.bank(f"noise-{split}")) for split in ("train", "validate", "test")
        )
        self.assertEqual(kept, 40 + 3)

    def test_every_corpus_is_named(self):
        used = self.facts()["used"]
        self.assertEqual(set(used), set(fake.KINDS))
        self.assertEqual(used["a_word"]["use"], ["train"])
        self.assertEqual(used["a_reader"]["use"], ["train", "validate", "test"])
        self.assertEqual(used["a_mixed"]["files"], ["clips.zip", "facts.zip"])

    def test_no_clip_is_in_two_banks(self):
        for kind in ("noise", "rir", "speech"):
            seen = {}
            for split in ("train", "validate", "test"):
                bank = self.bank(f"{kind}-{split}")
                self.assertTrue(len(bank))
                for index in range(len(bank)):
                    data = bank.read(index)
                    self.assertEqual(seen.setdefault(data, split), split)

    def test_the_held_out_keywords_stay_out(self):
        self.assertEqual(len(self.bank("keywords-train")), 12)

    def test_the_banks(self):
        positive = self.bank("features-positive")
        self.assertEqual(positive.width, 80)
        self.assertEqual(len(positive), 11 * self.recipe["augment"]["variants"])
        for item in positive.items:
            self.assertLess(item["end"], item["length"])
        checked = self.bank("verify-test-positive")
        self.assertEqual((checked.width, len(checked)), (2, 11))
        for item in checked.items:
            self.assertEqual(item["length"] - item["end"], 24000)
            self.assertEqual(item["text"], "Go on")
        self.assertEqual(self.facts()["banks"]["voice-test-positive"]["dropped"], 1)

    def test_a_split_is_stable(self):
        found = [prepare.split_of(1, f"group{number}") for number in range(4000)]
        self.assertEqual(
            found, [prepare.split_of(1, f"group{number}") for number in range(4000)]
        )
        self.assertAlmostEqual(found.count("train") / 4000, 0.8, 1)
        self.assertAlmostEqual(found.count("test") / 4000, 0.1, 1)

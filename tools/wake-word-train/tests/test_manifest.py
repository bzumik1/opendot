# SPDX-License-Identifier: MIT OR Apache-2.0
import copy
import unittest

from wwt import licences, manifest
from wwt.common import Refused, parse_json

GOOD = {
    "id": "clean_speech",
    "title": "Clean speech",
    "kind": "speech",
    "license": "CC0-1.0",
    "evidence_url": "https://example.org/clean",
    "attribution": "Somebody",
    "files": [
        {
            "name": "clean.tar.gz",
            "url": "https://example.org/clean.tar.gz",
            "size": 10,
            "sha256": "0" * 64,
        }
    ],
    "derived_from": [],
}

REJECTED = {
    "WHAM! and WHAMR!": "CC-BY-NC-4.0",
    "kahrendt/microwakeword precomputed features": "CC-BY-NC-4.0",
    "FMA: Free Music Archive": "per track",
    "CHiME-5 and CHiME-6": "CC-BY-SA-4.0",
    "DiPCo: Dinner Party Corpus": "CDLA-Permissive-1.0",
    "AudioSet": "CC-BY-4.0 for the labels only",
    "UrbanSound8K": "CC-BY-NC-4.0",
    "ESC-50": "CC-BY-NC-3.0",
    "MUSAN": "CC-BY-4.0",
    "MIT IR Survey": "unknown",
    "CMU L2-ARCTIC and the voices made from it": "CC-BY-NC-4.0",
    "Blizzard Lessac recordings and the voices made from them": "proprietary",
    "ARU speech corpus and the Piper voice made from it": "CC-BY-3.0",
    "Sam non-binary voice files and the Piper voice made from them": "Apache-2.0",
    "Alba speech corpus and the Piper voice made from it": (
        "CC-BY-4.0 with an added condition"
    ),
    "Piper voice ryan": "CC-BY-NC-SA-4.0",
    "Piper voices hfc_male and hfc_female": "CC-BY-NC-SA-4.0",
    "Piper voices northern_english_male and southern_english_female": "CC-BY-SA-4.0",
    "Piper voices amy, danny, kusal, jenny_dioco and alan": "unknown",
}


class Shipped(unittest.TestCase):
    def setUp(self):
        self.manifest = manifest.load_manifest()

    def test_every_corpus_is_permissive(self):
        for corpus in self.manifest["corpora"]:
            self.assertIn(corpus["license"], licences.ALLOWED)
            for source in corpus["derived_from"]:
                self.assertIn(source["license"], licences.ALLOWED)
            for licence in corpus.get("per_item", {"allow": {}})["allow"].values():
                self.assertIn(licence, licences.ALLOWED)

    def test_the_allowed_licences_are_these(self):
        self.assertEqual(
            licences.ALLOWED, ("Apache-2.0", "CC-BY-4.0", "CC0-1.0", "MIT")
        )

    def test_every_voice_names_its_data(self):
        voices = [c for c in self.manifest["corpora"] if c["kind"] == "voice"]
        self.assertTrue(voices)
        for voice in voices:
            self.assertTrue(voice["derived_from"], voice["id"])

    def test_wham_is_listed_as_rejected(self):
        found = [e for e in self.manifest["rejected"] if "WHAM" in e["title"]]
        self.assertEqual([entry["license"] for entry in found], ["CC-BY-NC-4.0"])

    def test_the_rejected_sources_are_these(self):
        self.assertEqual(
            {entry["title"]: entry["license"] for entry in self.manifest["rejected"]},
            REJECTED,
        )

    def test_a_rejected_source_cannot_come_back(self):
        for entry in self.manifest["rejected"]:
            for pattern in entry["match"]:
                changed = copy.deepcopy(self.manifest)
                changed["corpora"].append(
                    {**copy.deepcopy(GOOD), "title": f"The {pattern} data"}
                )
                with self.subTest(pattern), self.assertRaisesRegex(Refused, "names"):
                    manifest.check_manifest(changed)

    def test_the_trainer_is_pinned(self):
        trainer = manifest.load_trainer()
        self.assertEqual(trainer["license"], "Apache-2.0")
        names = {file["name"] for file in trainer["files"]}
        self.assertLessEqual({"LICENSE", "microwakeword/mixednet.py"}, names)

    def test_the_trainer_must_come_from_its_commit(self):
        trainer = manifest.load_trainer()
        trainer["files"][0]["url"] = "https://example.org/main/LICENSE"
        with self.assertRaisesRegex(Refused, "not from the pinned commit"):
            manifest.check_trainer(trainer)


class Rules(unittest.TestCase):
    def setUp(self):
        self.manifest = manifest.load_manifest()
        self.manifest["corpora"] = [copy.deepcopy(GOOD)]
        self.corpus = self.manifest["corpora"][0]

    def refused(self, reason):
        with self.assertRaisesRegex(Refused, reason):
            manifest.check_manifest(self.manifest)

    def test_the_base_is_accepted(self):
        manifest.check_manifest(self.manifest)

    def test_licences_that_are_refused(self):
        cases = {
            "non-commercial": (
                "CC-BY-NC-4.0",
                "CC-BY-NC-3.0",
                "CC-BY-NC-SA-4.0",
                "CC-BY-NC-ND-4.0",
                "cc-by-nc-2.0",
                "CC BY-NC 4.0",
                "PolyForm-Noncommercial-1.0.0",
                "Creative Commons Attribution Non Commercial",
            ),
            "forbids derivatives": (
                "CC-BY-ND-4.0",
                "cc-by-nd-3.0",
                "Attribution-NoDerivatives",
            ),
            "share-alike": ("CC-BY-SA-4.0", "CC-BY-SA-3.0", "ShareAlike"),
            "missing or unknown": (
                "",
                " ",
                "unknown",
                "UNKNOWN",
                "none",
                "NOASSERTION",
                "proprietary",
                "other",
                "custom",
                "public domain",
                "See dataset",
                "LicenseRef-Blizzard",
            ),
            "not one of": (
                "CC-BY-3.0",
                "CC-BY-4.0 ",
                "cc-by-4.0",
                "cc0-1.0",
                "GPL-3.0-only",
                "ODbL-1.0",
                "MIT AND CC-BY-4.0",
                "CC-BY-4.0 OR MIT",
            ),
            "has no licence": (None, 4, ["CC0-1.0"], {"id": "MIT"}),
        }
        for reason, values in cases.items():
            for value in values:
                with self.subTest(value):
                    self.corpus["license"] = value
                    self.refused(reason)

    def test_a_corpus_without_a_licence(self):
        del self.corpus["license"]
        self.refused("has no licence")

    def test_wham_under_any_licence_and_in_any_place(self):
        places = {
            "id": "wham_noise",
            "title": "The WHAM! noise data set",
            "evidence_url": "https://example.org/wham/",
            "attribution": "Whisper.ai, WHAM",
        }
        for key, value in places.items():
            with self.subTest(key):
                kept = self.corpus[key]
                self.corpus[key] = value
                self.refused("names the rejected source")
                self.corpus[key] = kept
        self.corpus["files"][0]["url"] = "https://example.org/wham_noise.zip"
        self.refused("names the rejected source")

    def test_whamr_is_refused_too(self):
        self.corpus["title"] = "WHAMR! reverberant"
        self.refused("names the rejected source")

    def test_wham_is_refused_even_when_the_list_forgets_it(self):
        with self.assertRaisesRegex(Refused, "rejected source 'wham'"):
            licences.check_name("wham_noise.zip", [], "a corpus")

    def test_other_spellings_of_a_rejected_name(self):
        for value in (
            "W.H.A.M. recordings",
            "noisewham",
            "W H A M",
            "ESC50",
            "Hi-Fi CAPTAIN",
            "Audio Set",
            "Urban Sound 8K",
            "FreeMusicArchive",
            "L2Arctic",
        ):
            with self.subTest(value):
                self.corpus["title"] = value
                self.refused("names the rejected source")

    def test_a_rejected_name_in_an_encoded_address(self):
        self.corpus["files"][0]["url"] = "https://example.org/w%68am.zip"
        self.refused("names the rejected source")

    def test_a_title_in_other_letters(self):
        for value in ("WH\u0410M", "Ca\u0301fe", "\uff37\uff28\uff21\uff2d"):
            with self.subTest(value):
                self.corpus["title"] = value
                self.refused("not plain ASCII")

    def test_accents_do_not_hide_a_name(self):
        self.corpus["attribution"] = "Made from W\u0124\u00c0M"
        self.refused("names the rejected source")

    def test_the_list_must_name_wham(self):
        self.manifest["rejected"] = [
            entry for entry in self.manifest["rejected"] if "WHAM" not in entry["title"]
        ]
        self.refused("do not list wham")

    def test_a_similar_word_is_not_wham(self):
        self.corpus["title"] = "Birmingham and Whitby speech"
        manifest.check_manifest(self.manifest)

    def test_a_source_of_a_corpus_is_checked(self):
        source = {
            "title": "Base voice",
            "license": "CC-BY-NC-SA-4.0",
            "url": "https://example.org/base",
            "attribution": "Somebody else",
        }
        self.corpus["derived_from"] = [source]
        self.refused("Base voice, a source of clean_speech, is non-commercial")
        source["license"] = "CC0-1.0"
        manifest.check_manifest(self.manifest)
        del source["attribution"]
        self.refused("has no attribution")
        source["attribution"] = "WHAM! noise"
        self.refused("names the rejected source")
        source["attribution"] = "Somebody"
        source["title"] = "WHAM! noise"
        self.refused("names the rejected source")

    def test_a_voice_without_sources(self):
        self.corpus["kind"] = "voice"
        self.refused("does not name its data")

    def voice(self):
        self.corpus |= {
            "kind": "voice",
            "base_voice": "hifi_tts_92",
            "derived_from": [
                {
                    "title": "Hi-Fi TTS (base voice hifi_tts_92)",
                    "license": "CC-BY-4.0",
                    "url": "https://example.org/base",
                    "attribution": "Somebody else",
                }
            ],
        }
        self.corpus["files"][0]["name"] = "MODEL_CARD"

    def test_the_base_of_a_voice(self):
        self.voice()
        manifest.check_manifest(self.manifest)
        self.corpus["base_voice"] = "rdh"
        self.refused("does not name the base voice rdh")
        for name in ("ryan", "amy", "lessac", "sam"):
            self.corpus["base_voice"] = name
            self.refused("names the rejected source")
        del self.corpus["base_voice"]
        self.refused("does not name its base voice")
        self.corpus |= {"base_voice": "none", "kind": "speech"}
        self.refused("is no voice but has a base voice")

    def test_a_voice_without_its_card(self):
        self.voice()
        self.corpus["files"][0]["name"] = "voice.onnx"
        self.refused("has no MODEL_CARD")

    def test_the_card_of_a_voice(self):
        self.voice()
        self.corpus["license"] = "CC-BY-4.0"
        address = "https://creativecommons.org/licenses/by/4.0/"
        tuned = "Finetuned from the U.S. English hifi_tts_92 base model (medium)."

        def check(licence, training):
            card = f"# Card\n\n* License: {licence}\n\n## Training\n\n{training}\n"
            manifest.check_card(self.corpus, card.encode())

        for licence in ("CC BY 4.0", "CC BY 4.0 (NVIDIA)", address):
            check(licence, tuned)
        for licence in ("CC0", "CC BY-NC-SA 4.0", "See URL", "CC BY 4.0 NC"):
            with (
                self.subTest(licence),
                self.assertRaisesRegex(Refused, "states another licence"),
            ):
                check(licence, tuned)
        for training in (
            "Finetuned from U.S. English lessac voice (medium quality).",
            "Finetuned from the lessac base model.",
            "Trained from scratch.",
            "See the hifi_tts_92 base model.",
        ):
            with (
                self.subTest(training),
                self.assertRaisesRegex(Refused, "names the base voice"),
            ):
                check("CC BY 4.0", training)
        self.corpus["base_voice"] = "none"
        check("CC BY 4.0", "Trained from scratch on train-clean-360.")
        with self.assertRaisesRegex(Refused, "is not a text"):
            manifest.check_card(self.corpus, b"\xff")
        with self.assertRaisesRegex(Refused, "does not describe"):
            manifest.check_card(self.corpus, b"* License: CC BY 4.0\n")

    def test_a_source_with_a_licence_for_each_item(self):
        for value in ("FSD50K", "FSD 50K sounds", "Clips from Freesound"):
            with self.subTest(value):
                self.corpus["title"] = value
                self.refused("a licence for each item")
        self.corpus["title"] = "Clean speech"
        self.corpus["files"][0]["url"] = "https://example.org/FSD50K.zip"
        self.refused("a licence for each item")
        self.corpus["files"][0]["url"] = "https://example.org/x.zip"
        self.corpus["derived_from"] = [
            {
                "title": "Freesound clips",
                "license": "CC0-1.0",
                "url": "https://example.org/base",
                "attribution": "Somebody else",
            }
        ]
        self.refused("a licence for each item")

    def test_item_licences(self):
        items = {
            "file": "clean.tar.gz",
            "member": "clips.json",
            "field": "license",
            "allow": {"http://creativecommons.org/publicdomain/zero/1.0/": "CC0-1.0"},
        }
        self.corpus["per_item"] = items
        manifest.check_manifest(self.manifest)
        address = "http://creativecommons.org/licenses/by-nc/3.0/"
        items["allow"] = {address: "CC-BY-NC-3.0"}
        self.refused("non-commercial")
        items["allow"] = {address: "CC0-1.0"}
        self.refused("which it is not")
        items["allow"] = {}
        self.refused("allows no item licence")

    def test_unsafe_file_names(self):
        for name in ("../x", "/etc/passwd", "a/../b", "", ".hidden", "a\\b", "a b\n"):
            with self.subTest(name):
                self.corpus["files"][0]["name"] = name
                self.refused("unsafe file name")

    def test_unsafe_addresses(self):
        for url in (
            "http://example.org/x",
            "file:///etc/passwd",
            "https://user:word@example.org/x",
            "https://localhost/x",
            "https://example.org/x#y",
            "https://",
        ):
            with self.subTest(url):
                self.corpus["files"][0]["url"] = url
                self.refused("address|host|credentials")

    def test_files_without_a_pin(self):
        for value in (None, "", "0" * 63, "A" * 64, "0" * 64 + "\n"):
            with self.subTest(value):
                self.corpus["files"][0]["sha256"] = value
                self.refused("no SHA-256")

    def test_unknown_and_missing_keys(self):
        self.corpus["note"] = "x"
        self.refused("unknown key: note")
        del self.corpus["note"], self.corpus["attribution"]
        self.refused("has no attribution")

    def test_a_corpus_listed_twice(self):
        self.manifest["corpora"].append(copy.deepcopy(self.corpus))
        self.refused("listed twice")

    def test_a_key_that_appears_twice(self):
        data = '{"license": "CC-BY-NC-4.0", "license": "CC0-1.0"}'
        with self.assertRaisesRegex(Refused, "appears twice"):
            parse_json(data, "a manifest")

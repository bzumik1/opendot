# SPDX-License-Identifier: MIT OR Apache-2.0
import copy
import unittest

from wwt import manifest, recipe
from wwt.common import Refused


class Recipe(unittest.TestCase):
    def setUp(self):
        self.manifest = manifest.load_manifest()
        self.recipe = recipe.load_recipe(recipe.RECIPE, self.manifest)

    def refused(self, reason):
        with self.assertRaisesRegex(Refused, reason):
            recipe.check_recipe(self.recipe, self.manifest)

    def test_the_shipped_recipe_is_accepted(self):
        recipe.check_recipe(self.recipe, self.manifest)

    def test_the_shipped_recipe_trains_with_one_thread(self):
        self.assertNotIn("threads", self.recipe["training"])

    def test_a_corpus_outside_the_manifest(self):
        self.recipe["audio"]["noise"]["train"][0]["corpus"] = "wham"
        self.refused("which the manifest does not list")

    def test_a_file_outside_the_manifest(self):
        self.recipe["audio"]["speech"]["train"][0]["files"] = ["other.tar.gz"]
        self.refused("does not list")

    def test_a_speaker_in_two_splits(self):
        voices = self.recipe["speech"]["voices"]
        voices["test"].append(copy.deepcopy(voices["train"][0]))
        self.refused("is in train and test")

    def test_a_file_in_two_splits(self):
        speech = self.recipe["audio"]["speech"]
        speech["test"].append(copy.deepcopy(speech["train"][0]))
        self.refused("is in two splits")

    def test_a_voice_used_as_noise(self):
        voice = self.recipe["speech"]["voices"]["train"][0]["corpus"]
        self.recipe["audio"]["rir"]["corpus"] = voice
        self.refused("cannot use")

    def test_names_and_phrases_the_agent_refuses(self):
        for name in ("Okay", "1a", "a-b", "", "a" * 33, "a\n"):
            with self.subTest(name):
                self.recipe["model"]["name"] = name
                self.refused("unsafe name")
        self.recipe["model"]["name"] = "okay"
        for phrase in ("", " a", "a ", 'a"b', "a\\b", "ž", "a" * 41):
            with self.subTest(phrase):
                self.recipe["model"]["phrase"] = phrase
                self.refused("unsafe phrase")

    def test_values_out_of_range(self):
        cases = (
            (("seed",), -1),
            (("seed",), 1.5),
            (("seed",), True),
            (("cutoffs",), []),
            (("cutoffs",), [127]),
            (("cutoffs",), [255]),
            (("cutoffs",), [200, 200]),
            (("acceptance", "stray"), 2),
            (("training", "phases"), []),
            (("training", "mix", "positive"), 0),
            (("augment", "rir"), 1.1),
            (("augment", "snr_db"), [5, -5]),
            (("augment", "variants"), 0),
            (("architecture", "stride"), 11),
            (("architecture", "residual_connection"), [0]),
            (("architecture", "mixconv_kernel_sizes"), [[4], [5], [5], [5]]),
            (("acceptance", "false_rejects"), 2),
            (("acceptance", "false_accepts_per_hour"), float("nan")),
            (("budgets", "model_bytes"), 0),
            (("selection", "false_accepts_per_hour"), 0.6),
            (("selection",), {}),
        )
        shipped = self.recipe
        for path, value in cases:
            with self.subTest(path=path, value=value):
                self.recipe = copy.deepcopy(shipped)
                place = self.recipe
                for part in path[:-1]:
                    place = place[part]
                place[path[-1]] = value
                self.refused(".")

    def test_unknown_keys(self):
        self.recipe["training"]["gpu"] = True
        self.refused("unknown key: gpu")

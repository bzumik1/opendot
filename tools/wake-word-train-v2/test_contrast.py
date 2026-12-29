# SPDX-License-Identifier: MIT OR Apache-2.0
import unittest
from unittest import mock

import contrast
import numpy as np
import render


class Tone:
    def __init__(self, seed, length, name):
        rng = np.random.default_rng(seed)
        self.path_name = name
        self.ids = [0, 1, 2]
        self.pcm = [rng.normal(size=length) * 900 for _ in self.ids]

    def __getitem__(self, i):
        return self.pcm[i]


def rendered(kind, variant):
    banks = {
        "speech-train": Tone(1, 60000, "speech-train"),
        "noise-train": Tone(2, 90000, "noise-train"),
        "voice-train-positive": Tone(3, 14000, "voice"),
        "voice-train-near_miss": Tone(4, 14000, "voice"),
    }
    state = {
        "banks": banks,
        "commands": [0],
        "languages": [],
        "front": None,
        "playback": np.ones((1, 9000)),
        "human": lambda key: banks["voice-train-positive"][0],
    }
    job = kind, "key", 0, 14000, variant
    with (
        mock.patch.multiple(render, create=True, **state),
        mock.patch.object(contrast, "quantize", lambda x: x),
        mock.patch.object(
            contrast, "crop", lambda x, end, n, rng, front: (x, end, n, rng.random())
        ),
    ):
        return contrast.example(job, False), contrast.example(job)


class ContrastTest(unittest.TestCase):
    def test_only_sound_before_the_word_and_noise_change(self):
        for kind in ("human", "positive", "near"):
            speech = same = 0
            for v in range(120):
                old, new = rendered(kind, v)
                assert old[1:] == new[1:]
                same += np.array_equal(old[0], new[0])
                change = np.abs(new[0] - old[0])
                n = new[2]
                loud = np.sqrt(np.mean(change[: n - 8000] ** 2))
                late = np.sqrt(np.mean(change[n + 14000 :] ** 2))
                speech += loud > 2 * late + 1e-6
            assert 30 < speech < 90, (kind, speech)
            assert same < (60 if kind == "human" else 30), (kind, same)

    def test_earlier_speech_ends_before_the_word(self):
        bank = Tone(1, 60000, "speech-train")
        seen = 0
        for seed in range(200):
            with mock.patch.object(render, "languages", [], create=True):
                x = contrast.earlier(np.random.default_rng(seed), bank, 40000, 700.0, 0.5)
            if x is None:
                continue
            seen += 1
            last = np.flatnonzero(x)[-1]
            assert len(x) == 40000
            assert 40000 - 8001 <= last < 40000 - 800
            ratio = 20 * np.log10(np.sqrt(np.mean(x[: last + 1] ** 2)) / 700)
            assert -6.1 < ratio < 3.1
        assert 70 < seen < 130

    def test_the_cutoff_is_the_lowest_that_stays_under_the_limit(self):
        hits = np.zeros(256, int)
        hits[:100], hits[100:200], hits[120], hits[200:255] = 50, 5, 1, 3
        assert contrast.lowest(hits, 3) == 200
        assert contrast.lowest(hits, 5) == 100
        assert contrast.lowest(hits, 2) is None
        assert contrast.lowest(hits, 60) == 0

    def test_outcomes(self):
        down, flat, wide = (-6, -9, -2), (0, -2, 2), (-3, -8, 1)

        def outcome(speech, noise, mixed):
            return contrast.verdict(
                {"speech_effect": speech, "noise_effect": noise, "mixed": mixed}
            )

        assert outcome(down, down, down) == "A"
        assert outcome(down, flat, down) == "B, speech"
        assert outcome(flat, down, down) == "B, noise"
        assert outcome(down, down, wide) == "C"
        assert outcome(flat, flat, down) == "D"
        assert outcome(flat, wide, down) == "E"
        assert outcome((-3, -5, 1), flat, down) == "E"
        assert outcome((-3, -6, -1e-12), flat, down) == "E"

    def test_the_reverse_check_takes_the_fewest_hits(self):
        missed = np.zeros((10, 4, 256))
        missed[:3, :, 100:] = 1
        missed[:4, 0, 200:] = 1
        hits = np.full(256, 9)
        hits[150], hits[160], hits[210] = 2, 2, 0
        assert contrast.reverse(missed, hits, 30) == (160, 30, 2)
        assert contrast.reverse(missed, hits, 31) == (210, 31, 0)
        missed[:] = 1
        assert contrast.reverse(missed, hits, 30) is None

    def test_missing_events_are_refused(self):
        answers = [[0, 0]] * 255 + [[0, 1]]
        with self.assertRaises(ValueError):
            contrast.judge(answers, 100, 200)


if __name__ == "__main__":
    unittest.main()

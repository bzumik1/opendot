# SPDX-License-Identifier: MIT OR Apache-2.0
import unittest

import crossed
import numpy as np


class Tone:
    def __init__(self, seed, length):
        rng = np.random.default_rng(seed)
        self.items = [length] * 3
        self.pcm = [rng.normal(size=length) * 1000 for _ in self.items]

    def __getitem__(self, i):
        return self.pcm[i]


def built(seed):
    word = np.random.default_rng(1).normal(size=12000) * 800
    rooms = [np.r_[np.zeros(40), 9000, np.random.default_rng(2).normal(size=4000) * 300]]
    rng = np.random.default_rng(seed)
    return crossed.scenes(rng, word, Tone(3, 50000), Tone(4, 9000), rooms)


class CrossedTest(unittest.TestCase):
    def test_cells_differ_only_by_what_was_added(self):
        for seed in range(30):
            cells, start, end, _ = built(seed)
            clear, speech, noise, both = (x.astype(int) for x in cells)
            assert {len(x) for x in cells} == {43200 + 12000 + 24000}
            assert (start, end) == (43200, 55200)
            assert np.abs(both - speech - noise + clear).max() <= 2
            assert np.abs((speech - clear)[: start - 8000]).max() > 20
            assert np.abs((noise - clear)[start:end]).max() > 2
            assert np.abs(clear[start:end]).max() > np.abs(clear[: start - 200]).max()
            assert max(np.abs(x).max() for x in cells) < 32768

    def test_earlier_speech_ends_before_the_word(self):
        seen = 0
        for seed in range(30):
            cells, start, _, _ = built(seed)
            change = np.flatnonzero(np.abs(cells[1].astype(int) - cells[0]) > 2)
            seen += change[-1] < start - 700
        assert seen >= 5

    def test_the_noise_has_the_drawn_ratio(self):
        for seed in range(20):
            cells, start, end, snr = built(seed)
            clear, _, noise, _ = (x.astype(float) for x in cells)
            got = 20 * np.log10(crossed.rms(clear[start:end]) / crossed.rms(noise - clear))
            assert abs(got - snr) < 1

    def test_only_a_hit_at_the_word_counts(self):
        assert crossed.outcome([], 100, 300) == [True, False, False]
        assert crossed.outcome([200], 100, 300) == [True, True, True]
        assert crossed.outcome([201], 100, 300) == [False, True, False]
        assert crossed.outcome([50, 16300], 100, 300) == [False, True, True]
        assert crossed.outcome([16301], 100, 300) == [True, True, False]

    def test_effects_are_paired_and_add_up(self):
        flags = np.zeros((40, 4))
        flags[:10, 1] = flags[:4, 2] = 1
        flags[:14, 3] = 1
        table = crossed.intervals([str(i % 8) for i in range(40)], flags)
        assert np.allclose(table["speech_effect"][0], 25)
        assert np.allclose(table["noise_effect"][0], 10)
        assert np.allclose(table["interaction"][0], 0)
        assert np.allclose(table["mixed"][0], (0 + 25 + 40 + 140) / 10)
        assert np.allclose(table["speech_alone"][0], 25)
        assert np.allclose(table["speech_in_noise"][0], 25)
        assert np.allclose(table["noise_after_speech"][0], 10)

    def test_opposite_effects_stay_visible(self):
        flags = np.zeros((50, 4))
        flags[:5, 0] = flags[:5, 3] = flags[:11, 1] = flags[:11, 2] = 1
        table = crossed.intervals([str(i) for i in range(50)], flags)
        assert np.allclose(table["speech_effect"][0], 0)
        assert np.allclose(table["speech_alone"][0], 12)
        assert np.allclose(table["interaction"][0], -24)

    def test_the_limit_itself_is_unclear(self):
        assert crossed.side([9, 5.1, 12], 5) == "above"
        assert crossed.side([2, -1, 4.9], 5) == "below"
        assert crossed.side([6, 4, 9], 5) == "unclear"
        for tie in (5.000000000000001, 4.999999999999999):
            assert crossed.side([tie] * 3, 5) == "unclear"
        for more in (1, 2):
            flags = np.zeros((20, 4))
            flags[:more] = 1
            flags[more, 1] = flags[more, 3] = 1
            table = crossed.intervals(["one"] * 20, flags)
            assert crossed.side(table["speech_effect"], 5) == "unclear"


if __name__ == "__main__":
    unittest.main()

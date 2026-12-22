# SPDX-License-Identifier: MIT OR Apache-2.0
import unittest

from tests import fixture

fixture.needs("numpy")

import numpy as np

from wwt import audio, scenes
from wwt.common import Refused

RATE = audio.RATE


def tone(frequency, seconds, rate=RATE, level=0.3):
    return level * np.sin(2 * np.pi * frequency * np.arange(int(seconds * rate)) / rate)


class Samples:
    def __init__(self, *items):
        self.items = [audio.to_bytes(item) for item in items]

    def __len__(self):
        return len(self.items)

    def read(self, index):
        return self.items[index]


class Audio(unittest.TestCase):
    def test_a_generator_depends_on_its_labels_only(self):
        first = audio.generator(1, "a", 2).random(4).tolist()
        self.assertEqual(first, audio.generator(1, "a", 2).random(4).tolist())
        for labels in ((1, "a", 3), (2, "a", 2), (1, "a2"), ("1", "a", 2)):
            self.assertNotEqual(first, audio.generator(*labels).random(4).tolist())

    def test_a_generator_never_changes(self):
        self.assertEqual(
            audio.generator(20261222, "x").integers(1 << 30, size=3).tolist(),
            [1067387916, 123689152, 235795173],
        )

    def test_resampling_keeps_a_tone(self):
        for rate in (8000, 22050, 44100, 48000):
            with self.subTest(rate):
                changed = audio.resample(tone(1000, 1, rate), rate, RATE)
                self.assertEqual(len(changed), RATE)
                middle = slice(RATE // 10, -RATE // 10)
                error = changed[middle] - tone(1000, 1)[middle]
                self.assertLess(np.abs(error).max(), 0.003)

    def test_resampling_removes_what_does_not_fit(self):
        changed = audio.resample(tone(12000, 1, 44100), 44100, RATE)
        self.assertLess(audio.rms(changed[1000:-1000]), 0.001)

    def test_bytes(self):
        samples = np.array([0, 0.5, -1, 1, 2, -2])
        data = audio.to_bytes(samples)
        self.assertEqual(
            np.frombuffer(data, "<i2").tolist(),
            [0, 16384, -32768, 32767, 32767, -32768],
        )
        self.assertEqual(audio.to_bytes(audio.from_bytes(data)), data)

    def test_the_active_part(self):
        samples = np.concatenate([np.zeros(RATE), tone(500, 0.5), np.zeros(RATE)])
        self.assertEqual(audio.active(samples), (RATE, RATE * 3 // 2))
        self.assertIsNone(audio.active(np.zeros(RATE)))
        self.assertIsNone(audio.active(np.zeros(10)))

    def test_a_room_does_not_move_the_phrase(self):
        response = np.zeros(4000)
        response[[700, 1500]] = 1.0, 0.4
        cut, peak = audio.direct_path(response)
        self.assertEqual((peak, int(np.argmax(cut))), (16, 16))
        click = np.zeros(RATE)
        click[5000] = 0.5
        wet = audio.reverberate(click, cut)
        self.assertEqual(len(wet), RATE)
        self.assertEqual(int(np.argmax(np.abs(wet))), 5000)
        self.assertAlmostEqual(audio.rms(wet), audio.rms(click), 6)
        with self.assertRaisesRegex(Refused, "silent"):
            audio.direct_path(np.zeros(100))

    def test_noise_is_added_at_its_ratio(self):
        signal, noise = tone(500, 1), tone(3000, 1, level=0.01)
        mixed = audio.add_at_snr(signal, audio.rms(signal), noise, 10)
        ratio = audio.rms(signal) / audio.rms(mixed - signal)
        self.assertAlmostEqual(20 * np.log10(ratio), 10, 3)
        same = audio.add_at_snr(signal, audio.rms(signal), noise * 0, 10)
        self.assertIs(same, signal)

    def test_a_segment(self):
        rng = audio.generator("segment")
        self.assertEqual(len(audio.segment(rng, np.arange(10.0), 35)), 35)
        self.assertEqual(len(audio.segment(rng, np.arange(100.0), 35)), 35)


class Scenes(unittest.TestCase):
    plan = {
        "rir": 1,
        "noise": 1,
        "babble": 1,
        "context": 1,
        "tilt": 1,
        "snr_db": [5, 20],
        "babble_snr_db": [10, 20],
        "speech_snr_db": [5, 20],
        "speech_noise": 1,
        "speech_rir": 1,
        "level_dbfs": [-30, -30],
    }

    def setUp(self):
        response = np.zeros(2000)
        response[16] = 0.9
        noise = audio.generator("noise").standard_normal(RATE * 5) * 0.05
        self.sources = scenes.Sources(
            Samples(noise), Samples(response), Samples(tone(300, 5))
        )

    def scene(self, seed, plan):
        return scenes.phrase(audio.generator(seed), tone(800, 0.7), self.sources, plan)

    def test_a_scene_is_repeatable(self):
        first, second = self.scene(1, self.plan), self.scene(1, self.plan)
        self.assertEqual(audio.to_bytes(first[0]), audio.to_bytes(second[0]))
        other = self.scene(2, self.plan)
        self.assertNotEqual(audio.to_bytes(first[0]), audio.to_bytes(other[0]))

    def test_the_place_of_the_phrase(self):
        quiet = dict.fromkeys(("rir", "noise", "babble", "context", "tilt"), 0)
        samples, start, end = self.scene(3, self.plan | quiet)
        self.assertEqual((start, end), (scenes.LEAD, scenes.LEAD + 11200))
        self.assertEqual(len(samples), end + scenes.TAIL)
        found = audio.active(samples, 20)
        self.assertLessEqual(abs(found[0] - start), 160)
        self.assertLessEqual(abs(found[1] - end), 160)
        level = 20 * np.log10(audio.rms(samples[start:end]))
        self.assertAlmostEqual(level, -30, 0)

    def test_a_scene_does_not_clip(self):
        samples, _, _ = self.scene(4, self.plan | {"level_dbfs": [0, 0]})
        self.assertLessEqual(np.abs(samples).max(), 0.99 + 1e-9)

    def test_other_scenes_keep_their_length(self):
        rng = audio.generator("other")
        samples = tone(400, 3)
        self.assertEqual(
            len(scenes.speech(rng, samples, self.sources, self.plan)), 3 * RATE
        )
        self.assertEqual(len(scenes.background(rng, samples, self.plan)), 3 * RATE)

import array
import importlib.util
import math
import pathlib
import unittest

spec = importlib.util.spec_from_file_location("dl2_audio", pathlib.Path(__file__).with_name("dl2_audio.py"))
dl2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(dl2)

FREQUENCY = 550


def source(seconds, frequency=FREQUENCY, percent=100, muted=False):
    gain = dl2.gain(percent, muted)
    return [
        int(dl2.SOURCE_AMPLITUDE * math.sin(2 * math.pi * frequency * index / 48_000) * gain)
        for index in range(round(48_000 * seconds))
    ]


def stereo(values):
    samples = array.array("h")
    for value in values:
        samples.extend((value, value))
    return samples


def hold(values):
    return [value for value in values for _ in range(2)]


def linear(values):
    out = []
    for index, value in enumerate(values):
        following = values[index + 1] if index + 1 < len(values) else value
        out += [value, (value + following) // 2]
    return out


def direct(seconds, frequency=FREQUENCY, gains=None):
    count = round(dl2.RATE * seconds)
    return [
        int(
            dl2.SOURCE_AMPLITUDE
            * math.sin(2 * math.pi * frequency * index / dl2.RATE)
            * (1 if gains is None else gains(index / dl2.RATE))
        )
        for index in range(count)
    ]


def failed(results):
    return [text for ok, text in results if not ok]


class Tones(unittest.TestCase):
    def judge(self, values, seconds=1, percent=100, muted=False, frequency=FREQUENCY):
        return failed(dl2.judge_tone(stereo(values), seconds, frequency, percent, muted))

    def test_converters_of_different_quality_pass(self):
        for convert in (hold, linear, lambda values: direct(1)):
            with self.subTest(convert=convert):
                self.assertEqual(self.judge(convert(source(1))), [])

    def test_every_level_passes(self):
        for percent, muted in ((35, False), (20, False), (70, False), (100, True)):
            with self.subTest(percent=percent, muted=muted):
                self.assertEqual(self.judge(linear(source(1, percent=percent, muted=muted)), 1, percent, muted), [])

    def test_a_longer_tone_passes(self):
        self.assertEqual(self.judge(linear(source(3)), 3), [])

    def test_a_few_frames_more_or_less_pass(self):
        values = linear(source(1))
        self.assertEqual(self.judge(values[:-100]), [])
        self.assertEqual(self.judge(values + values[-100:]), [])

    def test_unequal_channels_fail(self):
        samples = stereo(linear(source(1)))
        samples[1001] += 1
        self.assertEqual(failed(dl2.judge_tone(samples, 1, FREQUENCY, 100)), ["the two channels are identical"])

    def test_a_shifted_channel_fails(self):
        values = linear(source(1))
        samples = array.array("h")
        for left, right in zip(values, values[1:] + [0]):
            samples.extend((left, right))
        self.assertIn("the two channels are identical", failed(dl2.judge_tone(samples, 1, FREQUENCY, 100)))

    def test_mono_read_as_stereo_fails(self):
        samples = array.array("h", source(1))
        self.assertTrue(self.judge_samples(samples))

    def judge_samples(self, samples, seconds=1):
        return failed(dl2.judge_tone(samples, seconds, FREQUENCY, 100))

    def test_an_odd_number_of_samples_fails(self):
        samples = stereo(linear(source(1)))
        samples.append(5)
        self.assertEqual(self.judge_samples(samples), ["a whole number of frames"])

    def test_the_source_rate_played_at_96_khz_fails(self):
        values = source(1)
        failures = self.judge(values)
        self.assertTrue(any("s of audio" in text for text in failures))

    def test_a_wrong_pitch_fails(self):
        failures = self.judge(linear(source(1, 440)))
        self.assertTrue(any(text.startswith("pitch") for text in failures))
        failures = self.judge(linear(source(1, 551)))
        self.assertTrue(any(text.startswith("pitch") for text in failures))

    def test_a_wrong_level_fails(self):
        self.assertTrue(any(text.startswith("amplitude") for text in self.judge(linear(source(1, percent=50)))))
        self.assertTrue(any(text.startswith("amplitude") for text in self.judge(linear(source(1)), percent=35)))

    def test_noise_in_a_muted_answer_fails(self):
        values = [0] * 96_000
        values[40_000] = 30
        self.assertEqual(self.judge(values, muted=True), ["silent, peak 30"])
        self.assertEqual(self.judge([0] * 96_000, muted=True), [])

    def test_a_dropout_fails(self):
        values = linear(source(1))
        values[40_000:40_300] = [0] * 300
        self.assertTrue(failed(dl2.judge_tone(stereo(values), 1, FREQUENCY, 100)))

    def test_a_stutter_fails(self):
        values = linear(source(1))
        values[40_000:40_100] = values[39_900:40_000]
        self.assertTrue(failed(dl2.judge_tone(stereo(values), 1, FREQUENCY, 100)))

    def test_a_late_start_fails(self):
        values = [0] * 2000 + linear(source(1))[:-2000]
        self.assertTrue(any("edges" in text for text in self.judge(values)))

    def test_a_short_answer_fails(self):
        values = linear(source(1))[:90_000]
        self.assertTrue(any("s of audio" in text for text in self.judge(values)))

    def test_an_empty_capture_fails(self):
        self.assertTrue(self.judge([]))

    def test_too_little_to_measure_fails(self):
        self.assertTrue(failed(dl2.judge_part(stereo([0] * 100), FREQUENCY, 100)))


class Parts(unittest.TestCase):
    def test_a_cut_answer_passes(self):
        for cut in (30_000, 60_001, 95_999):
            with self.subTest(cut=cut):
                self.assertEqual(failed(dl2.judge_part(stereo(linear(source(2))[:cut]), FREQUENCY, 100)), [])

    def test_a_cut_answer_with_a_fade_passes(self):
        values = linear(source(2))[:60_000]
        for index in range(1920):
            values[-1 - index] = int(values[-1 - index] * index / 1920)
        self.assertEqual(failed(dl2.judge_part(stereo(values), FREQUENCY, 100)), [])

    def test_a_cut_answer_at_another_level_fails(self):
        self.assertTrue(failed(dl2.judge_part(stereo(linear(source(2))[:60_000]), FREQUENCY, 35)))


def ramp(before, after, at, length):
    def gains(time):
        if time <= at:
            return before
        if time >= at + length:
            return after
        return before + (after - before) * (time - at) / length

    return gains


class Changes(unittest.TestCase):
    def judge(self, gains, issued=96_000, before=(100, False), after=(20, False), seconds=3):
        return failed(
            dl2.judge_change(stereo(direct(seconds, gains=gains)), seconds, FREQUENCY, before, after, issued)
        )

    def test_a_ramp_after_the_command_passes(self):
        self.assertEqual(self.judge(ramp(1.0, 0.2, 1.5, 0.02), issued=96_000), [])

    def test_a_step_passes(self):
        self.assertEqual(self.judge(ramp(1.0, 0.2, 1.5, 0.0005)), [])

    def test_a_mute_passes(self):
        self.assertEqual(self.judge(ramp(1.0, 0.0, 1.5, 0.002), after=(100, True)), [])

    def test_an_unmute_passes(self):
        self.assertEqual(
            self.judge(ramp(0.0, 1.0, 1.5, 0.02), before=(100, True), after=(100, False)),
            [],
        )

    def test_a_slow_ramp_fails(self):
        self.assertTrue(any("takes" in text for text in self.judge(ramp(1.0, 0.2, 1.5, 0.1))))

    def test_a_change_before_the_command_fails(self):
        self.assertTrue(any("after the command" in text for text in self.judge(ramp(1.0, 0.2, 0.8, 0.02))))

    def test_no_change_fails(self):
        self.assertEqual(self.judge(lambda time: 1.0), ["the level changes"])

    def test_the_wrong_final_level_fails(self):
        self.assertTrue(failed(dl2.judge_change(stereo(direct(3, gains=ramp(1.0, 0.5, 1.5, 0.02))), 3, FREQUENCY, (100, False), (20, False), 96_000)))

    def test_a_dropout_after_the_change_fails(self):
        values = direct(3, gains=ramp(1.0, 0.2, 1.5, 0.02))
        values[250_000:250_400] = [0] * 400
        self.assertTrue(
            failed(dl2.judge_change(stereo(values), 3, FREQUENCY, (100, False), (20, False), 96_000))
        )

    def test_a_wrong_pitch_fails(self):
        values = direct(3, 600, gains=ramp(1.0, 0.2, 1.5, 0.02))
        failures = failed(dl2.judge_change(stereo(values), 3, FREQUENCY, (100, False), (20, False), 96_000))
        self.assertTrue(any(text.startswith("pitch") for text in failures))

    def test_unequal_channels_fail(self):
        samples = stereo(direct(3, gains=ramp(1.0, 0.2, 1.5, 0.02)))
        samples[2] += 1
        self.assertEqual(
            failed(dl2.judge_change(samples, 3, FREQUENCY, (100, False), (20, False), 96_000)),
            ["the two channels are identical"],
        )


class Helpers(unittest.TestCase):
    def test_the_gain_truncates_like_the_agent(self):
        self.assertEqual(dl2.gain(100), 1.0)
        self.assertEqual(dl2.gain(35), 22937 / 65536)
        self.assertEqual(dl2.gain(100, True), 0)

    def test_the_pitch_of_a_pure_tone(self):
        self.assertAlmostEqual(dl2.pitch(array.array("h", direct(1))), FREQUENCY, delta=0.01)

    def test_the_fit_of_a_pure_tone(self):
        amplitude, residual = dl2.fit(array.array("h", direct(1)), FREQUENCY)
        self.assertAlmostEqual(amplitude, 6000, delta=2)
        self.assertLess(residual, 0.001)

    def test_silence_has_no_pitch_and_no_edges(self):
        samples = array.array("h", [0] * 1000)
        self.assertIsNone(dl2.pitch(samples))
        self.assertIsNone(dl2.edges(samples, 10))


class Mutes(unittest.TestCase):
    CUTS = range(0, 175, 7)

    def cut(self, at, frequency=FREQUENCY, length=0.0):
        return direct(0.5, frequency, gains=ramp(1.0, 0.0, at, length))

    def judge(self, values):
        return failed(dl2.judge_change(stereo(values), 0.5, FREQUENCY, (100, False), (0, True), 23_000))

    def test_a_cut_at_any_phase_passes(self):
        for offset in self.CUTS:
            with self.subTest(offset=offset):
                self.assertEqual(self.judge(self.cut(0.25 + offset / dl2.RATE)), [])

    def test_a_fade_at_any_phase_passes(self):
        for offset in self.CUTS:
            with self.subTest(offset=offset):
                self.assertEqual(self.judge(self.cut(0.25 + offset / dl2.RATE, length=0.0005)), [])

    def test_the_pitch_ignores_the_silence_after_a_cut(self):
        for offset in self.CUTS:
            with self.subTest(offset=offset):
                values = direct(1)[: 48_000 + offset] + [0] * 48_000
                self.assertAlmostEqual(dl2.pitch(array.array("h", values)), FREQUENCY, delta=0.05)

    def test_the_pitch_after_a_cut_at_a_negative_sample(self):
        values = direct(1)
        end = next(index for index in range(24_000, 25_000) if values[index - 1] < -4000 and values[index] < -4000)
        padded = array.array("h", values[:end] + [0] * 1000)
        self.assertAlmostEqual(dl2.pitch(padded), FREQUENCY, delta=0.05)

    def test_a_wrong_pitch_before_a_cut_fails(self):
        for offset in self.CUTS:
            with self.subTest(offset=offset):
                failures = self.judge(self.cut(0.25 + offset / dl2.RATE, frequency=551))
                self.assertTrue(any(text.startswith("pitch") for text in failures))

    def test_a_wrong_pitch_before_a_fade_fails(self):
        for offset in self.CUTS:
            with self.subTest(offset=offset):
                failures = self.judge(self.cut(0.25 + offset / dl2.RATE, frequency=549, length=0.0005))
                self.assertTrue(any(text.startswith("pitch") for text in failures))

    def test_a_wrong_pitch_is_still_measured_with_silence_after_it(self):
        values = direct(1, 560)[:60_000] + [0] * 36_000
        measured = dl2.pitch(array.array("h", values))
        self.assertAlmostEqual(measured, 560, delta=0.05)
        self.assertGreater(abs(measured / FREQUENCY - 1), dl2.PITCH)


if __name__ == "__main__":
    unittest.main()

import contextlib
import csv
import importlib.util
import io
import json
import math
import random
import tempfile
import unittest
import wave
from array import array
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "echo_comparison", Path(__file__).with_name("echo-comparison.py"))
tool = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(tool)

RATE = 16000
GAP = 9.0
DELAYS = [0.2, 0.35, 0.7, 1.5, 3.0, 6.0]
TRUTH_LIMIT = 0.02


def speech(seed, seconds):
    draw = random.Random(seed)
    out = array("d")
    while len(out) < seconds * RATE:
        size = int(draw.uniform(0.09, 0.24) * RATE)
        pitch = draw.uniform(110, 220)
        formant = draw.uniform(500, 2200)
        level = draw.uniform(3000, 8000)
        parts = [(2 * math.pi * pitch * k / RATE, 1 / (1 + ((pitch * k - formant) / 500) ** 2) + 0.15)
                 for k in range(1, 12)]
        ramp = int(0.012 * RATE)
        for i in range(size):
            edge = min(1.0, (i + 1) / ramp, (size - i) / ramp)
            value = sum(weight * math.sin(step * i) for step, weight in parts)
            out.append(level * edge * (value / 3 + draw.gauss(0, 0.15)))
        out.extend([0.0] * int(draw.uniform(0.02, 0.07) * RATE))
    del out[int(seconds * RATE):]
    ramp = int(0.01 * RATE)
    for i in range(ramp):
        out[-1 - i] *= i / ramp
    for i in range(int(0.09 * RATE)):
        edge = min(1.0, i / ramp)
        out[-int(0.09 * RATE) + i] = 5000 * edge * math.sin(2 * math.pi * 300 * i / RATE) * min(
            1.0, (int(0.09 * RATE) - i) / ramp)
    return out


def tone(seconds=0.25, notes=(880, 1320)):
    half = int(seconds * RATE / len(notes))
    out = array("d")
    for hz in notes:
        for i in range(half):
            edge = min(1.0, (i + 1) / 160, (half - i) / 160)
            out.append(5000 * edge * math.sin(2 * math.pi * hz * i / RATE))
    return out


def write_wav(path, samples, rate=RATE, channels=1, width=2):
    data = array("h", (max(-32767, min(32767, int(value))) for value in samples))
    if width == 2 and channels == 1:
        payload = data.tobytes()
    else:
        payload = b"".join((b"\0" * (width - 2) + value.to_bytes(2, "little", signed=True)) * channels
                           for value in data)
    with wave.open(str(path), "wb") as stream:
        stream.setnchannels(channels)
        stream.setsampwidth(width)
        stream.setframerate(rate)
        stream.writeframes(payload)


def add_at(target, seconds, samples, factor=1.0):
    start = round(seconds * RATE)
    for i, value in enumerate(samples[:max(0, len(target) - start)]):
        target[start + i] += value * factor


class Session:
    def __init__(self, root, count=6, repeat=1):
        self.root = Path(root)
        source = self.root / "commands"
        source.mkdir()
        self.audio = {}
        for number in range(count):
            body = speech(100 + number, 1.4 + 0.15 * number)
            padded = array("d", [0.0] * int(0.2 * RATE)) + body + array("d", [0.0] * int(0.5 * RATE))
            name = f"{'pause' if number % 3 == 0 else 'short'}-{number}.wav"
            write_wav(source / name, padded)
            self.audio[name] = (padded, 0.2 + len(body) / RATE)
        with contextlib.redirect_stdout(io.StringIO()):
            tool.main(["make", "--commands", str(source), "--out", str(self.root / "out"),
                       "--gap", str(GAP), "--repeat", str(repeat)])
        self.data = json.loads((self.root / "out" / "session.json").read_text())

    def names(self):
        return [self.data["commands"][slot["sha256"]]["name"] for slot in self.data["slots"]]

    def record(self, answers, shift=1.7, noise_db=-30.0, echo=(), ppm=0.0, level_db=0.0,
               tones=None, extra=(), start_at=0.0, cut_at=None, **form):
        length = int((self.data["duration_s"] + shift + 1) * RATE)
        clean = array("d", bytes(8 * length))
        truth = []
        for number, (slot, name) in enumerate(zip(self.data["slots"], self.names())):
            audio, speech_end = self.audio[name]
            add_at(clean, shift + slot["start_s"], audio)
            end = shift + slot["start_s"] + speech_end
            truth.append(end)
            if tones and number in tones:
                offset, sound = tones[number]
                add_at(clean, end + offset, sound)
            if answers[number] is not None:
                delay, sound = answers[number]
                add_at(clean, end + delay, sound)
        for seconds, name in extra:
            add_at(clean, seconds, self.audio[name][0])
        mixed = array("d", clean)
        for seconds, factor in echo:
            add_at(mixed, seconds, clean, factor)
        draw = random.Random(7)
        rms = 2500 * 10 ** (noise_db / 20)
        hiss = [draw.gauss(0, rms) for _ in range(50021)]
        for i in range(length):
            mixed[i] += hiss[i % 50021]
        if ppm:
            step = 1 / (1 + ppm * 1e-6)
            stretched = array("d")
            for i in range(int((length - 1) / step)):
                at = i * step
                low = int(at)
                stretched.append(mixed[low] + (mixed[low + 1] - mixed[low]) * (at - low))
            mixed = stretched
        if cut_at is not None:
            del mixed[int(cut_at * RATE):]
        del mixed[:int(start_at * RATE)]
        factor = 10 ** (level_db / 20)
        path = self.root / f"recording-{len(list(self.root.glob('recording-*')))}.wav"
        write_wav(path, (value * factor for value in mixed), **form)
        scale = 1 + ppm * 1e-6
        return tool.analyse(self.data, path), [end * scale for end in truth]


ROOM = ((0.013, 0.35), (0.029, 0.2), (0.061, 0.1), (0.095, 0.05))


class ReadingTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.session = Session(cls.folder.name)
        cls.answers = [(delay, speech(200 + i, 1.2)) for i, delay in enumerate(DELAYS)]
        cls.errors = []

    @classmethod
    def tearDownClass(cls):
        if cls.errors:
            print(f"\ndelay error: worst {max(cls.errors) * 1000:.1f} ms, "
                  f"mean {sum(cls.errors) / len(cls.errors) * 1000:.1f} ms of {len(cls.errors)} answers")
        cls.folder.cleanup()

    def assert_delays(self, rows, truth, answers, scale=1.0):
        self.assertEqual([row["status"] for row in rows], ["answered"] * len(rows))
        for row, end, (delay, _) in zip(rows, truth, answers):
            self.assertLess(abs(float(row["speech_end_s"]) - end), TRUTH_LIMIT, row)
            error = abs(float(row["delay_s"]) - delay * scale)
            self.assertLess(error, TRUTH_LIMIT, row)
            self.errors.append(error)

    def test_delays_from_200_ms_to_6_s_in_noise(self):
        rows, truth = self.session.record(self.answers)
        self.assert_delays(rows, truth, self.answers)
        for row in rows:
            self.assertEqual(row["tone_s"], "")
            self.assertAlmostEqual(float(row["answer_s"]), 1.2, delta=0.05)

    def test_room_echo_slow_clock_and_low_level(self):
        for ppm in (100, -100):
            with self.subTest(ppm=ppm):
                rows, truth = self.session.record(self.answers, echo=ROOM, ppm=ppm, level_db=-20, shift=4.3)
                self.assert_delays(rows, truth, self.answers, 1 + ppm * 1e-6)

    def test_stereo_24_bit(self):
        rows, truth = self.session.record(self.answers, channels=2, width=3)
        self.assert_delays(rows, truth, self.answers)

    def test_missing_answer_is_not_a_number(self):
        answers = list(self.answers)
        answers[2] = None
        rows, _ = self.session.record(answers)
        self.assertEqual(rows[2]["status"], "no_answer")
        self.assertEqual(rows[2]["delay_s"], "")
        self.assertEqual(sum(row["status"] == "answered" for row in rows), 5)

    def test_end_tone_is_not_the_answer(self):
        answers = [(1.5, speech(300 + i, 1.0)) for i in range(6)]
        tones = {0: (0.3, tone()), 1: (0.5, tone(0.5, (660,))), 2: (0.3, tone()), 3: (1.0, tone(0.15))}
        answers[2] = None
        rows, truth = self.session.record(answers, tones=tones, echo=ROOM)
        for number, (offset, _) in tones.items():
            self.assertLess(abs(float(rows[number]["tone_s"]) - truth[number] - offset), TRUTH_LIMIT)
        self.assertEqual(rows[2]["status"], "no_answer")
        for number in (0, 1, 3, 4):
            self.assertLess(abs(float(rows[number]["delay_s"]) - 1.5), TRUTH_LIMIT, rows[number])

    def test_silences_inside_the_answer(self):
        def broken(seed, pause):
            return speech(seed, 0.8) + array("d", [0.0] * int(pause * RATE)) + speech(seed + 1, 0.8)

        pauses = [0.15, 0.25, 0.8, 0.15, 0.25, 0.8]
        answers = [(1.0, broken(400 + 2 * i, pause)) for i, pause in enumerate(pauses)]
        rows, _ = self.session.record(answers)
        for row, pause in zip(rows, pauses):
            lengths = [float(part.split(":")[1]) for part in row["silences"].split(";") if part]
            if pause < 0.2:
                self.assertEqual(lengths, [], row)
            else:
                self.assertEqual(len(lengths), 1, row)
                self.assertAlmostEqual(lengths[0], pause, delta=0.04)
        rows, _ = self.session.record(answers, echo=ROOM)
        for row, pause in zip(rows, pauses):
            lengths = [float(part.split(":")[1]) for part in row["silences"].split(";") if part]
            if pause == 0.8:
                self.assertEqual(len(lengths), 1, row)
                self.assertTrue(0.65 < lengths[0] <= 0.81, row)

    def test_command_heard_twice(self):
        answers = list(self.answers[:6])
        answers[0] = None
        slot = self.session.data["slots"][0]
        name = self.session.names()[0]
        rows, _ = self.session.record(answers, extra=[(1.7 + slot["start_s"] + 4.0, name)])
        self.assertEqual(rows[0]["status"], "disturbed")
        self.assertEqual(rows[0]["delay_s"], "")
        self.assertEqual([row["status"] for row in rows[1:]], ["answered"] * 5)

    def test_recorder_started_late_and_stopped_early(self):
        slots = self.session.data["slots"]
        skip = slots[1]["start_s"] + 1.0
        answers = [(0.7, speech(500 + i, 1.0)) for i in range(6)]
        answers[5] = None
        rows, _ = self.session.record(answers, shift=0.0, start_at=skip, cut_at=slots[5]["start_s"] + 3.0)
        self.assertEqual([row["status"] for row in rows],
                         ["not_found", "not_found", "answered", "answered", "answered", "incomplete"])

    def test_read_keeps_a_filled_table(self):
        out = self.session.root / "filled.csv"
        out.write_text("by hand\n")
        with self.assertRaises(SystemExit):
            tool.main(["read", "--session", str(self.session.root / "out" / "session.json"),
                       "--recording", "none.wav", "--out", str(out)])
        self.assertEqual(out.read_text(), "by hand\n")


class SessionTest(unittest.TestCase):
    def test_order_positions_and_speech_end(self):
        with tempfile.TemporaryDirectory() as folder:
            session = Session(folder, count=4, repeat=2)
            data = session.data
            self.assertEqual(len(data["slots"]), 8)
            names = session.names()
            self.assertEqual(sorted(names[:4]), sorted(names[4:]))
            for slot, name in zip(data["slots"], names):
                command = data["commands"][slot["sha256"]]
                self.assertAlmostEqual(command["speech_end_s"], session.audio[name][1], delta=0.01)
                self.assertIsNone(command["wake_end_s"])
            answers = [(1.0, speech(600 + i, 1.0)) for i in range(8)]
            rows, _ = session.record(answers)
            self.assertEqual([row["name"] for row in rows], names)
            for row in rows:
                self.assertAlmostEqual(float(row["delay_s"]), 1.0, delta=TRUTH_LIMIT)


def table(delay, count=24, silences="", cut="n", status="answered", wrong="n"):
    rows = []
    for number in range(count):
        row = dict.fromkeys(tool.COLUMNS, "")
        kind = "pause" if number % 2 == 0 else "long"
        row.update(name=f"{kind}-{number}.wav", sha256=f"{number:064x}", status=status,
                   delay_s=f"{delay + number % 5 * 0.1:.3f}", answer_s="6.000", silences=silences,
                   cut_off=cut, wrong=wrong)
        rows.append(row)
    return rows


def result(report, goal):
    line = next(line for line in report.splitlines() if line.startswith(f"| {goal} |") and line.count("|") == 5)
    return line.split("|")[4].strip()


class CompareTest(unittest.TestCase):
    def test_faster_is_met_and_slower_is_not(self):
        report = tool.compare_tables(table(1.0), table(2.0))
        self.assertEqual(result(report, "delay, median"), "met")
        self.assertEqual(result(report, "delay, 90th percentile"), "met")
        self.assertIn("none seen", result(report, "commands cut off"))
        report = tool.compare_tables(table(2.0), table(1.0))
        self.assertEqual(result(report, "delay, median"), "not met")
        self.assertEqual(result(report, "delay, 90th percentile"), "not met")

    def test_wide_interval_is_not_decided(self):
        ours, stock = table(1.0), table(1.0)
        for number, row in enumerate(ours):
            row["delay_s"] = f"{float(row['delay_s']) + (1.5 if number % 2 else -1.0):.3f}"
        self.assertEqual(result(tool.compare_tables(ours, stock), "delay, median"), "not decided")

    def test_too_few_commands(self):
        report = tool.compare_tables(table(1.0, count=5), table(2.0, count=5))
        self.assertIn("too few", result(report, "delay, median"))
        self.assertIn("Only 5 commands", report)

    def test_unanswered_commands_block_a_good_result(self):
        ours = table(1.0)
        ours[0].update(status="no_answer", delay_s="")
        report = tool.compare_tables(ours, table(2.0))
        self.assertIn("unanswered", result(report, "delay, median"))

    def test_silences_cut_offs_and_empty_columns(self):
        report = tool.compare_tables(table(1.0, silences="1.0:0.5;3.0:0.4", cut="y"), table(1.0))
        self.assertEqual(result(report, "commands cut off"), "not met")
        self.assertIn("not decided", result(report, "silences per minute"))
        report = tool.compare_tables(table(1.0, silences="1.0:0.5;3.0:0.4"), table(1.0))
        self.assertEqual(result(report, "silences per minute"), "not met")
        report = tool.compare_tables(table(1.0, cut=""), table(1.0, cut=""))
        self.assertIn("not decided", result(report, "commands cut off"))
        self.assertIn("not filled", report)

    def test_pairs_by_name_when_the_wake_words_differ(self):
        stock = table(2.0)
        for row in stock:
            row["sha256"] = "f" + row["sha256"][1:]
        self.assertIn("24 commands were heard on both devices", tool.compare_tables(table(1.0), stock))

    def test_reads_tables_from_files(self):
        with tempfile.TemporaryDirectory() as folder:
            paths = []
            for name, delimiter in (("a.csv", ","), ("b.csv", ";")):
                path = Path(folder) / name
                with path.open("w", newline="") as stream:
                    writer = csv.DictWriter(stream, tool.COLUMNS, delimiter=delimiter)
                    writer.writeheader()
                    writer.writerows(table(1.0))
                paths.append(path)
            self.assertEqual(len(tool.load(paths)), 48)


if __name__ == "__main__":
    unittest.main()

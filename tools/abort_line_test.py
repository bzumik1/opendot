import importlib.util
import pathlib
import unittest

spec = importlib.util.spec_from_file_location("abort_line", pathlib.Path(__file__).with_name("abort_line.py"))
abort_line = importlib.util.module_from_spec(spec)
spec.loader.exec_module(abort_line)

GATE = "input: closed at frame 2028350, muted, 1038 samples dropped so far"
RUN = [
    "voice: run 5 requested",
    "voice: run 5 streaming",
    "input: pressed at frame 2003570, reported at frame 2027570, 11 frames sent before",
]
END = ["voice: run 5 event run-end", "voice: run 5 idle, ended by the client, 19 frames sent"]
MUTED = "voice: run 5 aborting, muted, 19 frames sent"
LOST = "voice: run 5 aborting, the input closed, 19 frames sent"


def find(lines, mark=0, run=5, reasons=None):
    if reasons is None:
        return abort_line.abort_line(lines, mark, run)
    return abort_line.abort_line(lines, mark, run, reasons)


class Interleavings(unittest.TestCase):
    def test_the_mute_reaches_the_run_first(self):
        self.assertEqual(find(RUN + [MUTED, GATE] + END), MUTED)

    def test_the_closed_input_reaches_the_run_first(self):
        self.assertEqual(find(RUN + [LOST, GATE] + END), LOST)

    def test_the_gate_line_does_not_decide_the_reason(self):
        for line in (MUTED, LOST):
            self.assertEqual(find(RUN + [line, "input: closed at frame 1, xrun, 0 samples dropped so far"]), line)

    def test_the_frames_sent_come_from_the_matched_line(self):
        for line in (MUTED, LOST):
            self.assertEqual(abort_line.frames_sent(find(RUN + [line, GATE])), 19)


class Rejects(unittest.TestCase):
    def test_nothing_yet(self):
        self.assertIsNone(find(RUN + [GATE]))

    def test_another_run(self):
        for number in (4, 6, 15, 50, 0):
            for reason in abort_line.CUT_REASONS:
                self.assertIsNone(find(RUN + [f"voice: run {number} aborting, {reason}, 19 frames sent", GATE]), number)

    def test_before_the_mark(self):
        lines = RUN + [MUTED, GATE]
        self.assertIsNone(find(lines, len(lines)))
        self.assertIsNone(find(lines, lines.index(MUTED) + 1))
        self.assertEqual(find(lines, lines.index(MUTED)), MUTED)

    def test_unrelated_reasons_of_the_same_run(self):
        for reason in (
            "the agent stops",
            "the client reported an error",
            "the client does not answer",
            "no response from the client",
            "no end from the client",
            "the run is too long",
            "the connection is too slow",
            "the signalling failed",
            "stopped",
            "the client wants UDP audio",
            "the client took its answer back",
            "muted for now",
            "xrun",
            "unsynced",
            "",
        ):
            self.assertIsNone(find(RUN + [f"voice: run 5 aborting, {reason}, 19 frames sent", GATE] + END), reason)

    def test_other_phases_of_the_same_run(self):
        for phase in ("idle", "draining", "retiring", "streaming"):
            for reason in abort_line.CUT_REASONS:
                self.assertIsNone(find(RUN + [f"voice: run 5 {phase}, {reason}, 19 frames sent"]), phase)

    def test_a_fragment_or_a_longer_line(self):
        for line in (
            "voice: run 5 aborting, muted",
            "voice: run 5 aborting, muted, frames sent",
            "voice: run 5 aborting, muted, 19 frames sent later",
            "x voice: run 5 aborting, muted, 19 frames sent",
            "voice: run 5 aborting, the input closed",
            "input: closed at frame 1, muted, 1 samples dropped so far, aborting, muted, 19 frames sent",
        ):
            self.assertIsNone(find(RUN + [line]), line)

    def test_a_wrong_run_does_not_hide_the_right_one(self):
        wrong = "voice: run 4 aborting, muted, 3 frames sent"
        self.assertEqual(find(RUN + [wrong, "voice: run 5 aborting, the client reported an error, 19 frames sent", LOST]), LOST)

    def test_reasons_can_be_narrowed(self):
        self.assertIsNone(find(RUN + [LOST], reasons=("muted",)))
        self.assertEqual(find(RUN + [MUTED], reasons=("muted",)), MUTED)


if __name__ == "__main__":
    unittest.main()

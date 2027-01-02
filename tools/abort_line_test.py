import ast
import importlib.util
import pathlib
import re
import types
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


class Consumers(unittest.TestCase):
    HERE = pathlib.Path(__file__).parent

    def tree(self, name):
        return ast.parse((self.HERE / name).read_text())

    def function(self, tree, name):
        return next(node for node in ast.walk(tree) if isinstance(node, ast.AsyncFunctionDef) and node.name == name)

    def arguments(self, function):
        return [argument.arg for argument in function.args.args if argument.arg != "self"]

    def test_the_intent_wrapper_takes_what_the_cut_takes(self):
        cut = self.function(self.tree("ha-core-input-check.py"), "cut")
        wrapper = self.function(self.tree("ha-core-voice-sensors-check.py"), "without_intent")
        self.assertEqual(self.arguments(wrapper), self.arguments(cut))

    def test_the_intent_wrapper_passes_every_argument_on(self):
        wrapper = self.function(self.tree("ha-core-voice-sensors-check.py"), "without_intent")
        calls = [node for node in ast.walk(wrapper) if isinstance(node, ast.Call) and ast.unparse(node.func) == "self.cut"]
        self.assertEqual(len(calls), 1)
        self.assertEqual([ast.unparse(argument) for argument in calls[0].args], self.arguments(wrapper))

    def test_every_begin_unpacks_what_it_returns(self):
        begin = self.function(self.tree("ha-core-input-check.py"), "begin")
        returned = [node.value for node in ast.walk(begin) if isinstance(node, ast.Return)]
        self.assertEqual([len(value.elts) for value in returned], [3])
        for name in ("ha-core-input-check.py", "ha-core-voice-sensors-check.py"):
            for node in ast.walk(self.tree(name)):
                if isinstance(node, ast.Assign) and isinstance(node.value, ast.Await) and ast.unparse(node.value.value.func).endswith("begin") and ast.unparse(node.value.value.func) in ("begin", "voice.begin"):
                    self.assertEqual(len(node.targets[0].elts), 3, ast.unparse(node))

    def test_the_loss_check_counts_starts_and_not_replies(self):
        message = "nothing was started while waiting for the old pipeline"
        [condition] = [
            node.args[0] for node in ast.walk(self.tree("ha-core-loss-check.py"))
            if isinstance(node, ast.Call) and ast.unparse(node.func) == "check" and ast.unparse(node.args[1]) == repr(message)
        ]
        start, other = "voice: run 2 requested", "voice: run 3 requested"
        early, late = (f"voice: mute off, client yes, run 2 {phase}, 0 frames sent" for phase in ("starting", "requested"))
        for lines, expected in (
            ([early, start], True),
            ([start, late], True),
            ([], False),
            ([early], False),
            ([late], False),
            ([start, late, start], False),
            ([start, late, other], False),
            ([early, start, other], False),
        ):
            agent = types.SimpleNamespace(lines=["voice: run 1 requested", *lines])
            passed = eval(ast.unparse(condition), {"agent": agent, "mark": 1, "re": re})
            self.assertEqual(passed, expected, lines)


if __name__ == "__main__":
    unittest.main()

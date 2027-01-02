import ast
import asyncio
import importlib.util
import pathlib
import re
import types
import unittest

spec = importlib.util.spec_from_file_location("abort_line", pathlib.Path(__file__).with_name("abort_line.py"))
abort_line = importlib.util.module_from_spec(spec)
spec.loader.exec_module(abort_line)
ring_spec = importlib.util.spec_from_file_location("ring_release", pathlib.Path(__file__).with_name("ring_release.py"))
ring_release = importlib.util.module_from_spec(ring_spec)
ring_spec.loader.exec_module(ring_release)

GATE = "input: closed at frame 2028350, muted, 1038 samples dropped so far"
RUN = [
    "voice: run 5 requested",
    "voice: run 5 streaming",
    "input: pressed at frame 2003570, reported at frame 2027570, 11 frames sent before",
]
END = ["voice: run 5 event run-end", "voice: run 5 idle, ended by the client, 19 frames sent"]
MUTED = "voice: run 5 aborting, muted, 19 frames sent"
LOST = "voice: run 5 aborting, the input closed, 19 frames sent"

FAILED = "the signalling failed"
TAKEN = "is31fl3246:ledmod_5 (255 x [7 7 7]) is in use by something else"
UNASKED_END = "voice: run 27 idle, the signalling failed, 0 frames sent"
ABORTED_END = "voice: run 27 aborting, the signalling failed, 0 frames sent"
REQUESTED = "voice: run 27 requested"
STATUS = "voice: mute off, client yes, run 27 requested, 0 frames sent"
UNASKED = [
    "input: started at frame 11597870",
    "voice: run 27 ready to speak",
    f"panel: ring not written, {TAKEN}",
    UNASKED_END,
    "panel: signalling faulty, no run until it is verified",
    "input: rearming at frame 11598600",
    f"panel: ring not verified, {TAKEN}",
    "voice: mute off, client yes, run 27 idle, 0 frames sent",
]
ASKED = [
    REQUESTED,
    "voice: run 27 event run-start",
    "voice: run 27 event stt-start",
    "voice: run 27 ready to speak",
    f"panel: ring not written, {TAKEN}",
    ABORTED_END,
    "panel: signalling faulty, no run until it is verified",
]
WRITTEN_BEFORE_REQUESTED = [ASKED[4], *ASKED[:4], *ASKED[5:]]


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


def replaced(lines, old, *new):
    at = lines.index(old)
    return [*lines[:at], *new, *lines[at + 1 :]]


class Unasked(unittest.TestCase):
    def ended(self, lines, mark=0, run=27, reason=FAILED):
        return abort_line.ended_unasked(lines, mark, run, reason)

    def test_the_run_that_ended_before_its_request(self):
        for end in ("", "\n"):
            lines = [line + end for line in UNASKED]
            self.assertTrue(self.ended(lines))
            self.assertFalse(abort_line.requested(lines, 0, 27))

    def test_a_requested_run_is_never_taken_for_one(self):
        for lines in (ASKED, WRITTEN_BEFORE_REQUESTED):
            for end in ("", "\n"):
                self.assertTrue(abort_line.requested([line + end for line in lines], 0, 27))
                self.assertFalse(self.ended([line + end for line in lines]))

    def test_a_request_before_the_end_or_after_it(self):
        for lines in (replaced(UNASKED, UNASKED_END, REQUESTED, UNASKED_END), [*UNASKED, REQUESTED]):
            self.assertTrue(abort_line.requested(lines, 0, 27))
            self.assertFalse(self.ended(lines))

    def test_only_the_whole_line_of_the_same_run_is_a_request(self):
        for line in (STATUS, "voice: run 26 requested", "voice: run 2 requested", "voice: run 27 requested later", "x voice: run 27 requested"):
            self.assertFalse(abort_line.requested([line], 0, 27), line)
        self.assertFalse(abort_line.requested([REQUESTED], 1, 27))

    def test_a_missing_request_with_any_other_end(self):
        for end in (
            ABORTED_END,
            "voice: run 27 draining, the signalling failed, 0 frames sent",
            "voice: run 27 idle, the signalling failed, 1 frames sent",
            "voice: run 27 idle, the ring was not confirmed in time, 0 frames sent",
            "voice: run 27 idle, the request could not be sent, 0 frames sent",
            "voice: run 27 idle, stopped, 0 frames sent",
            "voice: run 26 idle, the signalling failed, 0 frames sent",
            "voice: run 27 idle, the signalling failed",
            "voice: run 27 idle, the signalling failed, 0 frames sent later",
        ):
            self.assertFalse(self.ended(replaced(UNASKED, UNASKED_END, end)), end)
        self.assertFalse(self.ended(replaced(UNASKED, UNASKED_END)))

    def test_a_second_end_or_another_run(self):
        for line in (UNASKED_END, ABORTED_END, "voice: run 28 ready to speak", "voice: run 28 requested", "voice: run 26 aborting, stopped, 3 frames sent"):
            self.assertFalse(self.ended([*UNASKED, line]), line)

    def test_before_the_mark(self):
        self.assertFalse(self.ended(UNASKED, UNASKED.index(UNASKED_END) + 1))


class Client:
    def __init__(self, then):
        self.then = then

    async def device_info(self):
        self.then()


class Dark(unittest.TestCase):
    FUNCTIONS = ("abandoned", "never_asked", "unsignalled")

    def play(self, lines, ended=False, request=None, frames=(), stops=(), late=None, runs=27):
        tree = ast.parse(pathlib.Path(__file__).with_name("ha-wake-latency-check.py").read_text())
        log, events, passed = [line + "\n" for line in lines], [], []

        def check(condition, message):
            if not condition:
                raise SystemExit(message)
            passed.append(message)

        async def idle():
            pass

        async def count():
            return runs

        async def sleep(_):
            pass

        assist = types.SimpleNamespace(
            answer=asyncio.Event(), ended=asyncio.Event(), request=request, frames=list(frames), stops=list(stops), event=events.append
        )
        assist.client = Client(lambda: late and late(assist, log))
        if ended:
            assist.ended.set()
        space = {
            "LOG": log, "SIGNALLING": FAILED, "aborts": abort_line, "check": check,
            "asyncio": types.SimpleNamespace(sleep=sleep, wait_for=lambda waiting, _: asyncio.wait_for(waiting, 0.01)),
        }
        functions = [node for node in tree.body if isinstance(node, ast.AsyncFunctionDef) and node.name in self.FUNCTIONS]
        self.assertEqual(len(functions), len(self.FUNCTIONS))
        exec(compile(ast.Module(functions, []), "ha-wake-latency-check.py", "exec"), space)
        bench = types.SimpleNamespace(
            assist=assist, runs=count, agent=types.SimpleNamespace(idle=idle), ring=ring_release.Ring("is31fl3246")
        )
        asyncio.run(space["unsignalled"](bench, 27, 0))
        return events, passed

    def fails(self, message, lines, **client):
        with self.assertRaises(SystemExit) as failure:
            self.play(lines, **client)
        self.assertEqual(str(failure.exception), message)

    def test_the_run_without_a_request_passes_and_the_client_hears_nothing(self):
        events, passed = self.play(UNASKED)
        self.assertEqual(events, [])
        self.assertEqual(len(passed), 5)

    def test_the_requested_run_still_waits_for_its_end_at_the_client(self):
        for lines in (ASKED, WRITTEN_BEFORE_REQUESTED):
            events, _ = self.play(lines, ended=True, request=("",), stops=[True])
            self.assertEqual(events, ["VOICE_ASSISTANT_RUN_END"])
            with self.assertRaises(TimeoutError):
                self.play(lines, request=("",))
            self.fails("the run is aborted, the client got no audio", lines, ended=True, request=("",), stops=[False])

    def test_a_lost_abort(self):
        for lines in (UNASKED[:3], replaced(UNASKED, UNASKED_END), ASKED[1:], replaced(UNASKED, UNASKED_END, ABORTED_END)):
            self.fails("without a request the signalling ended the run at once", lines)

    def test_a_request_the_agent_sent_all_the_same(self):
        with self.assertRaises(TimeoutError):
            self.play([*UNASKED, REQUESTED], request=("",))
        self.fails("the client got no request and no audio", UNASKED, request=("",))
        self.fails("the client got no request and no audio", UNASKED, stops=[True])
        for name, value in (("request", ("",)), ("stops", [True])):
            self.fails("the client gets no request and no audio afterwards", UNASKED, late=lambda assist, _: setattr(assist, name, value))

    def test_extra_sound(self):
        self.fails("the client got no request and no audio", UNASKED, frames=[b"sound"])
        self.fails("the client gets no request and no audio afterwards", UNASKED, late=lambda assist, _: assist.frames.append(b"sound"))

    def test_a_lit_ring(self):
        lit = "panel: ring ready 12 modules 255 x [0 0 20], 24 writes"
        self.fails("the ring is not lit", replaced(UNASKED, UNASKED_END, lit, UNASKED_END))
        self.fails("the ring is not lit", UNASKED, late=lambda _, log: log.append(lit + "\n"))

    def test_another_run_or_a_late_request_in_the_log(self):
        self.fails("no other run started", UNASKED, runs=28)
        for line in (REQUESTED, "voice: run 28 ready to speak"):
            self.fails("no other run started", UNASKED, late=lambda _, log: log.append(line + "\n"))

    def test_only_the_faulty_ring_may_end_without_a_request(self):
        tree = ast.parse(pathlib.Path(__file__).with_name("ha-wake-latency-check.py").read_text())

        def callers(name):
            return [
                node.name for node in ast.walk(tree) if isinstance(node, ast.AsyncFunctionDef)
                for call in ast.walk(node) if isinstance(call, ast.Call) and ast.unparse(call.func) == name
            ]

        self.assertEqual(callers("unsignalled"), ["dark"])
        self.assertEqual(callers("never_asked"), ["unsignalled"])
        self.assertEqual(callers("abandoned"), ["unsignalled", "cancelled", "too_late"])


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

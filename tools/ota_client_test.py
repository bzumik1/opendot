import asyncio
import importlib
import itertools
import json
import pathlib
import sys
import tempfile
import types
import unittest
from unittest import mock

INTEGRATION = pathlib.Path(__file__).resolve().parent.parent / "custom_components" / "opendot_ota"
JOB = "a1b2c3d4e5f60718293a4b5c6d7e8f90"
OPERATIONS = {
    "install": ("one", "1.1"),
    "rollback": ("one", "1.0"),
    "abandon": ("one", JOB),
    "allow-retry": ("one", "1.1"),
}


def line(value):
    return json.dumps(value, separators=(",", ":")).encode() + b"\n"


def result(state, error=None, ok=True):
    return line({"ok": ok, "state": state, "error": error})


MUTATIONS = {
    "ok": (True, line({"ok": True})),
    "lost": (True, b""),
    "garbage": (True, b"nope\n"),
    "silent": (True, None),
    "gone": (True, b""),
    "never": (False, b""),
    "refuse": (False, line({"ok": False, "error": "already_running"})),
    "stopped": (False, line({"ok": False, "error": "stopped"})),
    "ok_string": (True, line({"ok": "true"})),
    "ok_number": (True, line({"ok": 1})),
    "ok_null": (True, line({"ok": None})),
    "ok_list": (True, b"[]\n"),
    "refuse_null": (True, line({"ok": False, "error": None})),
    "refuse_empty": (True, line({"ok": False, "error": ""})),
    "refuse_number": (True, line({"ok": False, "error": 7})),
    "refuse_missing": (True, line({"ok": False})),
}
UNREADABLE = tuple(
    name for name in MUTATIONS if name not in ("ok", "gone", "never", "refuse", "stopped")
)
VALID = (("open", None), ("done", None), ("failed", "trial_not_started"))
UNKNOWN = ("unknown", None)
REFUSALS = {
    "malformed": line({"ok": False, "error": "malformed"}),
    "other": line({"ok": False, "error": "no_such_device"}),
}
MALFORMED = {
    "drop": b"",
    "bare": line({"ok": True}),
    "garbage": b"nope\n",
    "list": b"[]\n",
    "null_state": result(None),
    "number_state": result(1),
    "bogus_state": result("bogus"),
    "empty_state": result(""),
    "open_with_error": result("open", "trial_not_started"),
    "done_with_error": result("done", "trial_not_started"),
    "unknown_with_error": result("unknown", "trial_not_started"),
    "failed_null": result("failed"),
    "failed_empty": result("failed", ""),
    "failed_number": result("failed", 7),
    "failed_list": result("failed", ["trial_not_started"]),
    "ok_string": result("done", ok="true"),
    "ok_number": result("done", ok=1),
    "ok_null": result("done", ok=None),
    "refuse_null": line({"ok": False, "error": None}),
    "refuse_empty": line({"ok": False, "error": ""}),
    "refuse_number": line({"ok": False, "error": 7}),
    "state_missing": line({"ok": True, "error": None}),
    "error_missing": line({"ok": True, "state": "done"}),
}
LOOKUPS = {**MALFORMED, **REFUSALS, "stopped": line({"ok": False, "error": "stopped"})}


def load_client():
    package = types.ModuleType("opendot_ota")
    package.__path__ = [str(INTEGRATION)]
    sys.modules["opendot_ota"] = package
    return importlib.import_module("opendot_ota.client")


client = load_client()


class Controller:
    def __init__(self, path, mutation="ok", lookup="truthful", lag=0, settled=("open", None), script=()):
        self.path = path
        self.mutation = mutation
        self.lookup = lookup
        self.lag = lag
        self.settled = settled
        self.script = script
        self.mutations = []
        self.lookups = []
        self.known = set()
        self.server = None

    async def start(self):
        self.server = await asyncio.start_unix_server(self.serve, self.path)

    async def stop(self):
        if self.server:
            self.server.close()
            await self.server.wait_closed()

    async def serve(self, reader, writer):
        fields = (await reader.readline()).decode().split()
        try:
            if fields[0] == "result":
                self.answer_lookup(fields[1], writer)
            else:
                await self.answer_mutation(fields, reader, writer)
        finally:
            writer.close()

    def answer_lookup(self, request, writer):
        self.lookups.append(request)
        if self.script:
            writer.write(self.script[min(len(self.lookups), len(self.script)) - 1])
        elif self.lookup in LOOKUPS:
            writer.write(LOOKUPS[self.lookup])
        else:
            found = request in self.known and len(self.lookups) > self.lag
            writer.write(result(*(self.settled if found else UNKNOWN)))

    async def answer_mutation(self, fields, reader, writer):
        self.mutations.append(fields)
        ran, reply = MUTATIONS[self.mutation]
        if ran:
            self.known.add(fields[1])
        if self.mutation == "gone":
            pathlib.Path(self.path).unlink()
        if reply is None:
            await reader.read()
        else:
            writer.write(reply)


class Counting(client.ControllerClient):
    def __init__(self, socket, hook):
        super().__init__(socket)
        self.exchanges = 0
        self.hook = hook

    async def _exchange(self, line):
        self.exchanges += 1
        await self.hook(self.exchanges)
        return await super()._exchange(line)


class Isolated(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.paths = (str(pathlib.Path(directory.name) / f"{n}.sock") for n in itertools.count())
        for name, value in self.patches.items():
            patcher = mock.patch.object(client, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)


class SendTest(Isolated):
    patches = {"SEND_PAUSE": 0, "ANSWER_TIMEOUT": 0.2}

    async def attempt(self, operation, mutation="ok", lookup="truthful", lag=0, start_at=1, **options):
        controller = Controller(next(self.paths), mutation, lookup, lag, **options)

        async def hook(number):
            if number == start_at:
                await controller.start()

        caller = Counting(controller.path, hook)
        try:
            outcome = await caller.send(operation, *OPERATIONS[operation])
        except Exception as err:
            outcome = err
        finally:
            await controller.stop()
        return controller, caller, outcome

    def assert_one_mutation(self, controller, operation):
        self.assertEqual(len(controller.mutations), 1)
        self.assertEqual(controller.mutations[0][0], operation)
        self.assertEqual(len(controller.mutations[0][1]), 32)
        self.assertEqual(controller.mutations[0][2:], list(OPERATIONS[operation]))

    async def test_an_accepted_request_is_sent_once_and_not_looked_up(self):
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation)
                self.assert_one_mutation(controller, operation)
                self.assertEqual(outcome, controller.mutations[0][1])
                self.assertEqual(controller.lookups, [])
                self.assertEqual(caller.exchanges, 1)

    async def test_an_explicit_refusal_is_final(self):
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation, "refuse")
                self.assert_one_mutation(controller, operation)
                self.assertIsInstance(outcome, client.Refused)
                self.assertEqual(outcome.code, "already_running")
                self.assertEqual(controller.lookups, [])
                self.assertEqual(caller.exchanges, 1)

    async def test_an_unreadable_answer_is_one_mutation_and_one_lookup(self):
        for mutation in UNREADABLE:
            for operation in OPERATIONS:
                with self.subTest(mutation=mutation, operation=operation):
                    controller, caller, outcome = await self.attempt(operation, mutation)
                    self.assert_one_mutation(controller, operation)
                    request = controller.mutations[0][1]
                    self.assertEqual(outcome, request)
                    self.assertEqual(controller.lookups, [request])
                    self.assertEqual(caller.exchanges, 2)

    async def test_a_request_found_in_any_valid_state_is_known(self):
        for state in VALID:
            for operation in OPERATIONS:
                with self.subTest(state=state, operation=operation):
                    controller, caller, outcome = await self.attempt(operation, "lost", settled=state)
                    self.assert_one_mutation(controller, operation)
                    request = controller.mutations[0][1]
                    self.assertEqual(outcome, request)
                    self.assertEqual(controller.lookups, [request])
                    self.assertEqual(caller.exchanges, 2)

    async def test_a_slow_acceptance_is_found_by_repeated_lookups(self):
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation, "lost", lag=client.SEND_ATTEMPTS - 1)
                self.assert_one_mutation(controller, operation)
                request = controller.mutations[0][1]
                self.assertEqual(outcome, request)
                self.assertEqual(controller.lookups, [request] * client.SEND_ATTEMPTS)

    async def test_a_request_that_stays_unknown_is_an_unknown_outcome(self):
        cases = (("never", 0), ("lost", client.SEND_ATTEMPTS))
        for mutation, lag in cases:
            for operation in OPERATIONS:
                with self.subTest(mutation=mutation, operation=operation):
                    controller, caller, outcome = await self.attempt(operation, mutation, lag=lag)
                    self.assert_one_mutation(controller, operation)
                    self.assertIsInstance(outcome, client.OutcomeUnknown)
                    self.assertNotIsInstance(outcome, client.Unavailable)
                    self.assertEqual(outcome.request, controller.mutations[0][1])
                    self.assertEqual(controller.lookups, [outcome.request] * client.SEND_ATTEMPTS)

    async def test_a_failing_lookup_is_an_unknown_outcome(self):
        for lookup in LOOKUPS:
            for operation in OPERATIONS:
                with self.subTest(lookup=lookup, operation=operation):
                    controller, caller, outcome = await self.attempt(operation, "lost", lookup)
                    self.assert_one_mutation(controller, operation)
                    self.assertIsInstance(outcome, client.OutcomeUnknown)
                    self.assertEqual(outcome.request, controller.mutations[0][1])
                    self.assertEqual(len(controller.lookups), client.SEND_ATTEMPTS)
                    self.assertEqual(caller.exchanges, 1 + client.SEND_ATTEMPTS)

    async def test_a_transient_lookup_failure_is_retried(self):
        failures = (MALFORMED["null_state"], REFUSALS["malformed"], MALFORMED["failed_null"])
        for operation in OPERATIONS:
            with self.subTest(operation):
                script = (*failures, result("done"))
                controller, caller, outcome = await self.attempt(operation, "lost", script=script)
                self.assert_one_mutation(controller, operation)
                self.assertEqual(outcome, controller.mutations[0][1])
                self.assertEqual(len(controller.lookups), len(script))

    async def test_lookup_retries_are_bounded(self):
        script = (*(MALFORMED["bogus_state"],) * client.SEND_ATTEMPTS, result("done"))
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation, "lost", script=script)
                self.assert_one_mutation(controller, operation)
                self.assertIsInstance(outcome, client.OutcomeUnknown)
                self.assertEqual(len(controller.lookups), client.SEND_ATTEMPTS)

    async def test_a_controller_that_vanishes_after_the_write_is_an_unknown_outcome(self):
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation, "gone")
                self.assert_one_mutation(controller, operation)
                self.assertIsInstance(outcome, client.OutcomeUnknown)
                self.assertNotIsInstance(outcome, client.Unavailable)
                self.assertEqual(controller.lookups, [])
                self.assertEqual(caller.exchanges, 1 + client.SEND_ATTEMPTS)

    async def test_a_stopping_controller_that_knows_nothing_is_an_unknown_outcome(self):
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation, "stopped")
                self.assert_one_mutation(controller, operation)
                self.assertIsInstance(outcome, client.OutcomeUnknown)
                self.assertEqual(len(controller.lookups), client.SEND_ATTEMPTS)

    async def test_a_controller_that_never_connects_is_not_sent(self):
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation, start_at=None)
                self.assertIsInstance(outcome, client.NotSent)
                self.assertEqual(caller.exchanges, client.SEND_ATTEMPTS)
                self.assertEqual(controller.mutations, [])
                self.assertEqual(controller.lookups, [])

    async def test_connection_failures_before_a_write_are_retried(self):
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation, start_at=3)
                self.assert_one_mutation(controller, operation)
                self.assertEqual(outcome, controller.mutations[0][1])
                self.assertEqual(caller.exchanges, 3)
                self.assertEqual(controller.lookups, [])

    async def test_a_lost_answer_after_connection_failures_is_not_resent(self):
        for operation in OPERATIONS:
            with self.subTest(operation):
                controller, caller, outcome = await self.attempt(operation, "lost", start_at=3)
                self.assert_one_mutation(controller, operation)
                request = controller.mutations[0][1]
                self.assertEqual(outcome, request)
                self.assertEqual(controller.lookups, [request])
                self.assertEqual(caller.exchanges, 4)


class ResultTest(Isolated):
    patches = {"SEND_PAUSE": 0, "ANSWER_TIMEOUT": 0.2, "JOB_PAUSE": 0.001, "SILENCE_LIMIT": 0.05}
    REQUEST = "0123456789abcdef0123456789abcdef"

    async def serving(self, *script):
        controller = Controller(next(self.paths), script=script)
        await controller.start()
        self.addAsyncCleanup(controller.stop)
        return controller, client.ControllerClient(controller.path)

    async def finish(self, caller):
        async with asyncio.timeout(5):
            return await caller.finished(self.REQUEST)

    async def test_knows_accepts_every_valid_result(self):
        for state, error in (*VALID, UNKNOWN):
            with self.subTest(state=state):
                controller, caller = await self.serving(result(state, error))
                self.assertEqual(await caller.knows(self.REQUEST), state != "unknown")
                self.assertEqual(controller.lookups, [self.REQUEST])

    async def test_knows_never_counts_a_malformed_result_as_known(self):
        for name, raw in MALFORMED.items():
            with self.subTest(name):
                controller, caller = await self.serving(raw)
                with self.assertRaises(client.Unavailable):
                    await caller.knows(self.REQUEST)

    async def test_knows_reports_a_refusal(self):
        for name, raw in REFUSALS.items():
            with self.subTest(name):
                controller, caller = await self.serving(raw)
                with self.assertRaises(client.Refused) as raised:
                    await caller.knows(self.REQUEST)
                self.assertEqual(raised.exception.code, json.loads(raw)["error"])

    async def test_finished_returns_the_recorded_outcome(self):
        cases = (
            ((result("done"),), None),
            ((result("failed", "trial_not_started"),), "trial_not_started"),
            ((result("open"), result("open"), result("done")), None),
            ((result("open"), result("failed", "no_trial")), "no_trial"),
        )
        for script, expected in cases:
            with self.subTest(script=script):
                controller, caller = await self.serving(*script)
                self.assertEqual(await self.finish(caller), expected)
                self.assertEqual(len(controller.lookups), len(script))

    async def test_finished_reports_an_unknown_request(self):
        for script in ((result("unknown"),), (result("open"), result("unknown"))):
            with self.subTest(script=script):
                controller, caller = await self.serving(*script)
                with self.assertRaises(client.OutcomeUnknown) as raised:
                    await self.finish(caller)
                self.assertEqual(raised.exception.request, self.REQUEST)
                self.assertEqual(len(controller.lookups), len(script))

    async def test_finished_never_succeeds_on_a_malformed_result(self):
        for name, raw in MALFORMED.items():
            with self.subTest(name):
                controller, caller = await self.serving(raw)
                with self.assertRaises(client.OutcomeUnknown) as raised:
                    await self.finish(caller)
                self.assertEqual(raised.exception.request, self.REQUEST)
                self.assertTrue(controller.lookups)

    async def test_finished_survives_a_transient_malformed_result(self):
        for name, raw in MALFORMED.items():
            with self.subTest(name):
                controller, caller = await self.serving(raw, result("failed", "no_trial"))
                self.assertEqual(await self.finish(caller), "no_trial")

    async def test_finished_gives_up_on_a_refused_lookup(self):
        for name, raw in REFUSALS.items():
            with self.subTest(name):
                controller, caller = await self.serving(raw)
                with self.assertRaises(client.OutcomeUnknown) as raised:
                    await self.finish(caller)
                self.assertEqual(raised.exception.request, self.REQUEST)
                self.assertEqual(len(controller.lookups), 1)


class StatusTest(Isolated):
    patches = {"ANSWER_TIMEOUT": 0.5}

    async def devices(self, reply):
        async def serve(reader, writer):
            await reader.readline()
            writer.write(reply)
            writer.close()

        path = next(self.paths)
        server = await asyncio.start_unix_server(serve, path)
        self.addAsyncCleanup(server.wait_closed)
        self.addCleanup(server.close)
        return await client.ControllerClient(path).devices()

    @staticmethod
    def status(*evidence):
        devices = [
            {
                "id": f"d{n}", "evidence": e, "reachable": False, "running": None,
                "offer": "1.0", "versions": ["1.0"], "blocked": [], "previous": None,
                "job": None, "last": None, "reverted": False, "note": None,
            }
            for n, e in enumerate(evidence)
        ]
        return line({"ok": True, "devices": devices})

    async def test_simulated_and_real_devices_are_accepted(self):
        found = await self.devices(self.status("simulated", "device"))
        self.assertEqual({k: v["evidence"] for k, v in found.items()}, {"d0": "simulated", "d1": "device"})

    async def test_any_other_evidence_is_unreadable(self):
        for evidence in ("Device", "real", "", None, 1, ["device"]):
            with self.subTest(evidence=evidence):
                with self.assertRaises(client.Unavailable):
                    await self.devices(self.status("device", evidence))

    async def test_a_device_without_evidence_is_unreadable(self):
        for reply in (
            line({"ok": True, "devices": [{"id": "one"}]}),
            line({"ok": True, "devices": [{"evidence": "device"}]}),
            line({"ok": True, "devices": [1]}),
            line({"ok": True}),
        ):
            with self.subTest(reply=reply):
                with self.assertRaises(client.Unavailable):
                    await self.devices(reply)


if __name__ == "__main__":
    unittest.main()

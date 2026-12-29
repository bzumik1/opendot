import asyncio
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

from custom_components.opendot_ota import client as client_module
from custom_components.opendot_ota.client import (
    ControllerClient,
    NotAsked,
    NotSent,
    OutcomeUnknown,
    Refused,
    Unavailable,
    Unreadable,
)
from custom_components.opendot_ota.const import ANSWER_LIMIT, SEND_ATTEMPTS
from tests.controller import SocketController, line
from tests.opendot_ota.conftest import FIT, Controller, status

MISSING = object()
RESULT_OPEN = {"ok": True, "state": "open", "error": None}
RESULT_DONE = {"ok": True, "state": "done", "error": None}
RESULT_UNKNOWN = {"ok": True, "state": "unknown", "error": None}


@pytest.fixture
async def lab(tmp_path: Path) -> AsyncIterator[Controller]:
    async with Controller(tmp_path / "c.sock") as running:
        yield running


@pytest.fixture
def client(lab: Controller) -> ControllerClient:
    return ControllerClient(str(lab.path))


@pytest.fixture
def missing_client(tmp_path: Path) -> ControllerClient:
    return ControllerClient(str(tmp_path / "missing.sock"))


@pytest.fixture(autouse=True)
def no_pauses() -> Any:
    with (
        patch.object(client_module, "SEND_PAUSE", 0),
        patch.object(client_module, "JOB_PAUSE", 0),
    ):
        yield


async def settled(server: SocketController) -> int:
    for _ in range(100):
        if server.open == 0:
            break
        await asyncio.sleep(0.01)
    return server.open


async def serve_raw(path: Path, reply: bytes | None) -> SocketController:
    async def answer(_: str) -> bytes | None:
        return reply

    server = SocketController(path, answer)
    await server.start()
    return server


def scripted(path: Path, replies: list[bytes | None]) -> SocketController:
    queue = list(replies)

    async def answer(_: str) -> bytes | None:
        return queue.pop(0) if len(queue) > 1 else queue[0]

    return SocketController(path, answer)


JOB = {"request": "r1", "op": "install", "version": "1.1", "trial": True}
LAST = {"request": "r0", "op": "rollback", "version": "1.0", "error": "trial_failed"}


def full_device() -> dict[str, Any]:
    return status(
        "one",
        job=JOB,
        last=LAST,
        previous="0.9",
        note="recovery_required",
        reverted=True,
        last_trial_refusal="device_refused:another-boot",
        extra="ignored",
    )


async def test_status_with_all_optional_fields_is_parsed(
    lab: Controller, client: ControllerClient
) -> None:
    device = full_device()
    device["running"]["extra"] = "ignored"
    device["job"] = JOB | {"extra": 1}
    lab.devices = [device, status("two", running=None, previous=None, offer="2.0")]
    devices = await client.devices()
    assert sorted(devices) == ["one", "two"]
    assert devices["one"] == {
        "id": "one",
        "evidence": "simulated",
        "reachable": True,
        "running": {
            "version": "1.0",
            "fit_sha256": FIT,
            "slot": "a",
            "reason": "normal",
            "committed": True,
            "undecided": False,
        },
        "offer": "1.1",
        "versions": ["1.0", "1.1"],
        "blocked": [],
        "previous": "0.9",
        "job": JOB,
        "last": LAST,
        "reverted": True,
        "last_trial_refusal": "device_refused:another-boot",
        "note": "recovery_required",
        "uboot": None,
    }
    assert devices["two"]["running"] is None
    assert devices["two"]["previous"] is None
    assert lab.asked == ["status"]


async def test_status_without_trial_refusal_field_reads_none(
    lab: Controller, client: ControllerClient
) -> None:
    device = status("one")
    del device["last_trial_refusal"]
    lab.devices = [device]
    assert (await client.devices())["one"]["last_trial_refusal"] is None


async def test_status_with_running_version_none_is_parsed(
    lab: Controller, client: ControllerClient
) -> None:
    device = status("one")
    device["running"]["version"] = None
    lab.devices = [device]
    running = (await client.devices())["one"]["running"]
    assert running is not None
    assert running["version"] is None


async def test_status_with_device_evidence_is_parsed(
    lab: Controller, client: ControllerClient
) -> None:
    lab.devices = [status("one", evidence="device")]
    assert (await client.devices())["one"]["evidence"] == "device"


async def test_status_with_no_devices_is_empty(lab: Controller, client: ControllerClient) -> None:
    lab.devices = []
    assert await client.devices() == {}


def broken(path: tuple[str, ...], value: Any = MISSING) -> dict[str, Any]:
    device = full_device()
    target: Any = device
    for step in path[:-1]:
        target = target[step]
    if value is MISSING:
        del target[path[-1]]
    else:
        target[path[-1]] = value
    return device


MALFORMED_DEVICES: list[tuple[tuple[str, ...], Any]] = [
    *[
        ((field,), MISSING)
        for field in (
            "id",
            "evidence",
            "reachable",
            "running",
            "offer",
            "versions",
            "blocked",
            "previous",
            "job",
            "last",
            "reverted",
            "note",
        )
    ],
    *[
        (("running", field), MISSING)
        for field in ("version", "fit_sha256", "slot", "reason", "committed", "undecided")
    ],
    *[(("job", field), MISSING) for field in ("request", "op", "version", "trial")],
    *[(("last", field), MISSING) for field in ("request", "op", "version", "error")],
    (("id",), True),
    (("id",), ""),
    (("id",), 5),
    (("evidence",), "other"),
    (("evidence",), 3),
    (("reachable",), "true"),
    (("reachable",), 1),
    (("running",), "x"),
    (("running",), []),
    (("running", "version"), ""),
    (("running", "version"), 1),
    (("running", "fit_sha256"), ""),
    (("running", "slot"), None),
    (("running", "reason"), 2),
    (("running", "committed"), "yes"),
    (("running", "undecided"), 0),
    (("offer",), ""),
    (("offer",), None),
    (("versions",), "1.0"),
    (("versions",), [1]),
    (("versions",), [""]),
    (("blocked",), "x"),
    (("blocked",), [None]),
    (("previous",), ""),
    (("previous",), 2),
    (("job",), "x"),
    (("job", "request"), ""),
    (("job", "op"), 3),
    (("job", "version"), None),
    (("job", "trial"), "no"),
    (("last",), 5),
    (("last", "request"), ""),
    (("last", "op"), None),
    (("last", "version"), ""),
    (("last", "error"), ""),
    (("last", "error"), 4),
    (("reverted",), "no"),
    (("note",), ""),
    (("note",), 7),
    (("last_trial_refusal",), ""),
    (("last_trial_refusal",), 3),
]


@pytest.mark.parametrize(
    ("path", "value"),
    MALFORMED_DEVICES,
    ids=[
        f"{'.'.join(path)}-{'missing' if v is MISSING else repr(v)}"
        for path, v in MALFORMED_DEVICES
    ],
)
async def test_status_with_malformed_device_is_unavailable(
    lab: Controller, client: ControllerClient, path: tuple[str, ...], value: Any
) -> None:
    lab.devices = [status("two"), broken(path, value)]
    with pytest.raises(Unavailable, match="unreadable answer"):
        await client.devices()


@pytest.mark.parametrize(
    "answer",
    [
        {"ok": True},
        {"ok": True, "devices": {}},
        {"ok": True, "devices": "one"},
        {"ok": True, "devices": None},
        {"ok": True, "devices": [1]},
        {"ok": True, "devices": ["one"]},
        {"ok": True, "devices": [None]},
        {"ok": True, "devices": [[]]},
    ],
    ids=["missing", "dict", "text", "none", "numbers", "texts", "nones", "lists"],
)
async def test_status_with_malformed_device_list_is_unavailable(
    lab: Controller, client: ControllerClient, answer: dict[str, Any]
) -> None:
    lab.raw["status"] = line(answer)
    with pytest.raises(Unavailable, match="unreadable answer"):
        await client.devices()


async def test_status_with_duplicate_device_id_is_unavailable(
    lab: Controller, client: ControllerClient
) -> None:
    lab.devices = [status("one"), status("one", offer="2.0")]
    with pytest.raises(Unavailable, match="unreadable answer"):
        await client.devices()


@pytest.mark.parametrize(
    "answer",
    [
        {"ok": "yes", "devices": []},
        {"ok": 1, "devices": []},
        {"ok": None, "devices": []},
        {"ok": False},
        {"ok": False, "error": ""},
        {"ok": False, "error": 5},
        {"ok": False, "error": None},
        {"devices": []},
    ],
    ids=[
        "text",
        "number",
        "none",
        "no-error",
        "empty-error",
        "number-error",
        "none-error",
        "no-ok",
    ],
)
async def test_answer_with_malformed_ok_or_error_is_unavailable(
    lab: Controller, client: ControllerClient, answer: dict[str, Any]
) -> None:
    lab.raw["status"] = line(answer)
    with pytest.raises(Unavailable, match="unreadable answer"):
        await client.ask("status")


@pytest.mark.parametrize(
    "reply",
    [b"nope\n", b"\n", b"[1]\n", b'"x"\n', b"7\n", b"null\n", b"[" * 200_000 + b"\n"],
    ids=["text", "empty-line", "list", "string", "number", "null", "deeply-nested"],
)
async def test_answer_that_is_not_a_json_object_is_unavailable(
    lab: Controller, client: ControllerClient, reply: bytes
) -> None:
    lab.raw["status"] = reply
    with pytest.raises(Unavailable, match="unreadable answer"):
        await client.ask("status")


async def test_answer_over_the_limit_is_unavailable(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["status"] = b"a" * (ANSWER_LIMIT + 10) + b"\n"
    with pytest.raises(Unreadable):
        await client.ask("status")


async def test_answer_without_newline_is_unavailable(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["status"] = b'{"ok": true, "devices": []}'
    with pytest.raises(Unavailable, match="unreadable answer"):
        await client.ask("status")


async def test_immediate_disconnect_is_unavailable(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["status"] = None
    with pytest.raises(Unavailable, match="no answer"):
        await client.ask("status")


async def test_the_test_controller_ignores_a_connection_without_a_request(lab: Controller) -> None:
    _, writer = await asyncio.open_unix_connection(str(lab.path))
    writer.close()
    await writer.wait_closed()
    await asyncio.sleep(0.05)
    assert await settled(lab) == 0
    assert lab.asked == []


async def never_connects(*_: Any, **__: Any) -> None:
    await asyncio.Event().wait()


@pytest.mark.parametrize(
    "failure", [ValueError("no connection"), never_connects], ids=["value-error", "time-limit"]
)
async def test_a_failed_connection_means_not_sent(
    lab: Controller, client: ControllerClient, failure: Any
) -> None:
    connect = AsyncMock(side_effect=failure)
    with (
        patch.object(client_module, "ANSWER_TIMEOUT", 0.05),
        patch.object(client_module.asyncio, "open_unix_connection", connect),
        pytest.raises(NotSent),
    ):
        await client.send("install", "one", "1.1")
    assert connect.await_count == SEND_ATTEMPTS
    assert lab.asked == []


@pytest.mark.parametrize(
    ("too_long", "error"), [(False, Unavailable), (True, Unreadable)], ids=["silent", "too-long"]
)
async def test_a_failure_after_the_request_was_written_looks_it_up_and_never_sends_it_again(
    lab: Controller, client: ControllerClient, too_long: bool, error: type[Unavailable]
) -> None:
    async def answer(request: str) -> bytes | None:
        if request.startswith("result"):
            return line(RESULT_OPEN)
        if too_long:
            return b"a" * (ANSWER_LIMIT + 10) + b"\n"
        await asyncio.sleep(0.6)
        return None

    lab.answer = answer
    with patch.object(client_module, "ANSWER_TIMEOUT", 0.5):
        with pytest.raises(error) as caught:
            await client.ask("install", "r0", "one", "1.1")
        assert not isinstance(caught.value, NotSent)
        lab.asked.clear()
        assert await client.send("install", "one", "1.1", request="r1") == "r1"
    assert lab.asked == ["install r1 one 1.1", "result r1"]
    await asyncio.sleep(0.2)
    assert await settled(lab) == 0


async def test_connecting_and_answering_share_one_time_limit(
    lab: Controller, client: ControllerClient
) -> None:
    connect = asyncio.open_unix_connection
    reply = lab.answer

    async def slow_connect(*args: Any, **kwargs: Any) -> Any:
        await asyncio.sleep(0.3)
        return await connect(*args, **kwargs)

    async def slow_answer(request: str) -> bytes | None:
        await asyncio.sleep(0.3)
        return await reply(request)

    lab.answer = slow_answer
    with (
        patch.object(client_module, "ANSWER_TIMEOUT", 0.5),
        patch.object(client_module.asyncio, "open_unix_connection", slow_connect),
        pytest.raises(Unavailable) as caught,
    ):
        await client.ask("status")
    assert not isinstance(caught.value, NotSent)
    await asyncio.sleep(0.2)
    assert await settled(lab) == 0


async def test_a_cancel_while_connecting_stays_a_cancel(client: ControllerClient) -> None:
    connect = AsyncMock(side_effect=never_connects)
    with patch.object(client_module.asyncio, "open_unix_connection", connect):
        asking = asyncio.create_task(client.ask("status"))
        await asyncio.sleep(0.01)
        asking.cancel()
        with pytest.raises(asyncio.CancelledError):
            await asking


async def test_stopped_controller_is_unavailable(lab: Controller, client: ControllerClient) -> None:
    lab.raw["status"] = line({"ok": False, "error": "stopped"})
    with pytest.raises(Unavailable, match="stopping"):
        await client.ask("status")


async def test_refusal_carries_the_controller_code(
    lab: Controller, client: ControllerClient
) -> None:
    lab.refusal = "busy"
    with pytest.raises(Refused) as caught:
        await client.ask("install", "r1", "1.1")
    assert caught.value.code == "busy"
    assert not isinstance(caught.value, NotAsked)


async def test_ask_returns_the_whole_answer(lab: Controller, client: ControllerClient) -> None:
    lab.raw["ping"] = line({"ok": True, "extra": [1]})
    assert await client.ask("ping") == {"ok": True, "extra": [1]}


async def test_ask_joins_fields_into_one_line(lab: Controller, client: ControllerClient) -> None:
    await client.ask("install", "r1", "1.1")
    assert lab.asked == ["install r1 1.1"]


async def test_ask_times_out_on_a_silent_controller(tmp_path: Path) -> None:
    quiet = asyncio.Event()

    async def silent(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        await reader.readline()
        await reader.read()
        quiet.set()
        writer.close()

    server = await asyncio.start_unix_server(silent, tmp_path / "s.sock")
    try:
        with patch.object(client_module, "ANSWER_TIMEOUT", 0.05), pytest.raises(Unavailable):
            await ControllerClient(str(tmp_path / "s.sock")).ask("status")
        await asyncio.wait_for(quiet.wait(), 1)
    finally:
        server.close()
        server.close_clients()
        await server.wait_closed()


async def test_ask_closes_the_connection_when_cancelled(tmp_path: Path) -> None:
    arrived = asyncio.Event()
    quiet = asyncio.Event()

    async def silent(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        await reader.readline()
        arrived.set()
        await reader.read()
        quiet.set()
        writer.close()

    server = await asyncio.start_unix_server(silent, tmp_path / "s.sock")
    try:
        task = asyncio.create_task(ControllerClient(str(tmp_path / "s.sock")).ask("status"))
        await asyncio.wait_for(arrived.wait(), 1)
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
        await asyncio.wait_for(quiet.wait(), 1)
    finally:
        server.close()
        server.close_clients()
        await server.wait_closed()


async def test_connection_is_closed_after_success(
    lab: Controller, client: ControllerClient
) -> None:
    await client.devices()
    assert await settled(lab) == 0


async def test_connection_is_closed_after_refusal(
    lab: Controller, client: ControllerClient
) -> None:
    lab.refusal = "busy"
    with pytest.raises(Refused):
        await client.ask("install", "r1", "1.1")
    assert await settled(lab) == 0


async def test_connection_is_closed_after_malformed_answer(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["status"] = b"nope\n"
    with pytest.raises(Unavailable):
        await client.devices()
    assert await settled(lab) == 0


def fake_connection(reply: bytes) -> tuple[MagicMock, MagicMock]:
    reader = MagicMock()
    reader.readline = AsyncMock(return_value=reply)
    writer = MagicMock()
    writer.drain = AsyncMock()
    writer.wait_closed = AsyncMock()
    return reader, writer


async def test_unwritten_data_aborts_the_transport(missing_client: ControllerClient) -> None:
    reader, writer = fake_connection(b'{"ok": true}\n')
    writer.transport.get_write_buffer_size.return_value = 7
    with patch.object(
        client_module.asyncio, "open_unix_connection", AsyncMock(return_value=(reader, writer))
    ):
        assert await missing_client.ask("ping") == {"ok": True}
    writer.transport.abort.assert_called_once_with()
    writer.close.assert_called_once_with()
    writer.wait_closed.assert_awaited_once_with()


async def test_flushed_transport_is_not_aborted(missing_client: ControllerClient) -> None:
    reader, writer = fake_connection(b'{"ok": true}\n')
    writer.transport.get_write_buffer_size.return_value = 0
    with patch.object(
        client_module.asyncio, "open_unix_connection", AsyncMock(return_value=(reader, writer))
    ):
        await missing_client.ask("ping")
    writer.transport.abort.assert_not_called()
    writer.close.assert_called_once_with()
    writer.wait_closed.assert_awaited_once_with()


async def test_error_from_wait_closed_does_not_mask_the_answer(
    missing_client: ControllerClient,
) -> None:
    reader, writer = fake_connection(b'{"ok": true, "devices": []}\n')
    writer.transport.get_write_buffer_size.return_value = 0
    writer.wait_closed = AsyncMock(side_effect=ConnectionResetError("gone"))
    with patch.object(
        client_module.asyncio, "open_unix_connection", AsyncMock(return_value=(reader, writer))
    ):
        assert await missing_client.devices() == {}


@pytest.mark.parametrize(
    "fields",
    [
        ("",),
        ("status", ""),
        ("install", "a b"),
        ("install", "a\tb"),
        ("install", "a\nb"),
        ("install", "caf\u00e9"),
        ("install", "a\u00a0b"),
    ],
    ids=["empty", "empty-second", "space", "tab", "newline", "non-ascii", "no-break-space"],
)
async def test_ask_with_bad_field_is_not_asked(
    lab: Controller, client: ControllerClient, fields: tuple[str, ...]
) -> None:
    with pytest.raises(NotAsked) as caught:
        await client.ask(*fields)
    assert caught.value.code == "malformed"
    assert lab.asked == []
    assert lab.open == 0


async def test_send_with_bad_field_is_not_asked(lab: Controller, client: ControllerClient) -> None:
    with pytest.raises(NotAsked):
        await client.send("install", "1 1")
    assert lab.asked == []


async def test_send_with_bad_request_id_is_not_asked(
    lab: Controller, client: ControllerClient
) -> None:
    with pytest.raises(NotAsked):
        await client.send("install", "1.1", request="a b")
    assert lab.asked == []


async def test_send_uses_the_given_request_id(lab: Controller, client: ControllerClient) -> None:
    assert await client.send("install", "1.1", "one", request="given") == "given"
    assert lab.asked == ["install given 1.1 one"]


async def test_send_generates_a_request_id(lab: Controller, client: ControllerClient) -> None:
    request = await client.send("rollback", "one")
    assert len(request) == 32
    assert int(request, 16) >= 0
    assert lab.asked == [f"rollback {request} one"]


async def test_send_generates_a_new_request_id_each_time(
    lab: Controller, client: ControllerClient
) -> None:
    first = await client.send("rollback", "one")
    second = await client.send("rollback", "one")
    assert first != second


async def test_send_returns_without_lookup_after_a_refusal_is_not_raised(
    lab: Controller, client: ControllerClient
) -> None:
    await client.send("abandon", "one", request="r1")
    assert lab.sent("result") == []


async def test_send_to_a_missing_socket_retries_with_the_same_request(
    missing_client: ControllerClient,
) -> None:
    with (
        patch.object(missing_client, "ask", wraps=missing_client.ask) as spy,
        pytest.raises(NotSent),
    ):
        await missing_client.send("install", "1.1", request="r1")
    assert spy.call_count == SEND_ATTEMPTS
    assert all(call.args == ("install", "r1", "1.1") for call in spy.call_args_list)


async def test_send_pauses_between_attempts(missing_client: ControllerClient) -> None:
    sleeps = AsyncMock()
    with (
        patch.object(client_module, "SEND_PAUSE", 3),
        patch.object(client_module.asyncio, "sleep", sleeps),
        pytest.raises(NotSent),
    ):
        await missing_client.send("install", "1.1")
    assert [call.args for call in sleeps.call_args_list] == [(3,)] * (SEND_ATTEMPTS - 1)


async def test_send_succeeds_when_the_controller_appears_between_attempts(
    tmp_path: Path,
) -> None:
    path = tmp_path / "late.sock"
    client = ControllerClient(str(path))
    late = Controller(path)
    original = client.ask
    calls = 0

    async def ask(*fields: str) -> dict[str, Any]:
        nonlocal calls
        calls += 1
        if calls == 3:
            await late.start()
        return await original(*fields)

    try:
        with patch.object(client, "ask", ask):
            assert await client.send("install", "1.1", request="r1") == "r1"
        assert calls == 3
        assert late.asked == ["install r1 1.1"]
    finally:
        await late.stop()


async def test_missing_socket_is_not_sent_and_unavailable(
    missing_client: ControllerClient,
) -> None:
    with pytest.raises(NotSent) as caught:
        await missing_client.ask("status")
    assert isinstance(caught.value, Unavailable)


async def test_send_looks_up_the_request_after_a_lost_answer(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["install"] = None
    lab.results["r1"] = RESULT_OPEN
    assert await client.send("install", "1.1", request="r1") == "r1"
    assert lab.sent("install") == [["install", "r1", "1.1"]]
    assert lab.sent("result") == [["result", "r1"]]


async def test_send_with_unreadable_answer_looks_up_the_request(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["install"] = b"garbage\n"
    lab.results["r1"] = RESULT_DONE
    assert await client.send("install", "1.1", request="r1") == "r1"


async def test_send_with_an_unknown_request_after_a_lost_answer_is_outcome_unknown(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["install"] = None
    with pytest.raises(OutcomeUnknown) as caught:
        await client.send("install", "1.1", request="r1")
    assert caught.value.request == "r1"
    assert len(lab.sent("result")) == SEND_ATTEMPTS
    assert len(lab.sent("install")) == 1


async def test_send_whose_lookup_is_refused_is_outcome_unknown(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["install"] = None
    lab.raw["result"] = line({"ok": False, "error": "busy"})
    with pytest.raises(OutcomeUnknown):
        await client.send("install", "1.1", request="r1")
    assert len(lab.sent("result")) == SEND_ATTEMPTS


async def test_send_whose_lookup_is_unreadable_is_outcome_unknown(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["install"] = None
    lab.raw["result"] = line({"ok": True, "state": "odd", "error": None})
    with pytest.raises(OutcomeUnknown):
        await client.send("install", "1.1", request="r1")


async def test_send_finds_the_request_on_a_later_lookup(tmp_path: Path) -> None:
    server = scripted(
        tmp_path / "s.sock",
        [None, line(RESULT_UNKNOWN), None, line(RESULT_DONE)],
    )
    async with server:
        assert await ControllerClient(str(server.path)).send("install", "1.1", request="r1") == "r1"
    assert server.asked == ["install r1 1.1", "result r1", "result r1", "result r1"]


async def test_send_with_a_stopped_controller_looks_up_the_request(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["install"] = line({"ok": False, "error": "stopped"})
    lab.results["r1"] = RESULT_OPEN
    assert await client.send("install", "1.1", request="r1") == "r1"


async def test_send_with_a_refusal_raises_it(lab: Controller, client: ControllerClient) -> None:
    lab.refusal = "unknown_device"
    with pytest.raises(Refused) as caught:
        await client.send("install", "1.1", request="r1")
    assert caught.value.code == "unknown_device"
    assert lab.sent("result") == []


@pytest.mark.parametrize(
    ("state", "expected"),
    [("open", True), ("done", True), ("unknown", False)],
)
async def test_knows_reports_whether_the_controller_has_a_record(
    lab: Controller, client: ControllerClient, state: str, expected: bool
) -> None:
    lab.results["r1"] = {"ok": True, "state": state, "error": None}
    assert await client.knows("r1") is expected


async def test_knows_a_failed_request(lab: Controller, client: ControllerClient) -> None:
    lab.results["r1"] = {"ok": True, "state": "failed", "error": "trial_failed"}
    assert await client.knows("r1") is True


@pytest.mark.parametrize(
    "answer",
    [
        {"ok": True},
        {"ok": True, "state": "done"},
        {"ok": True, "error": None},
        {"ok": True, "state": "weird", "error": None},
        {"ok": True, "state": "open", "error": "x"},
        {"ok": True, "state": "done", "error": "x"},
        {"ok": True, "state": "unknown", "error": "x"},
        {"ok": True, "state": "failed", "error": None},
        {"ok": True, "state": "failed", "error": ""},
        {"ok": True, "state": "failed", "error": 3},
    ],
    ids=[
        "empty",
        "no-error",
        "no-state",
        "weird-state",
        "open-error",
        "done-error",
        "unknown-error",
        "failed-none",
        "failed-empty",
        "failed-number",
    ],
)
async def test_knows_with_malformed_result_is_unavailable(
    lab: Controller, client: ControllerClient, answer: dict[str, Any]
) -> None:
    lab.results["r1"] = answer
    with pytest.raises(Unavailable, match="unreadable answer"):
        await client.knows("r1")


async def test_knows_with_bad_request_is_not_asked(
    lab: Controller, client: ControllerClient
) -> None:
    with pytest.raises(NotAsked):
        await client.knows("a b")


async def test_finished_waits_while_open_then_returns_none_for_done(tmp_path: Path) -> None:
    server = scripted(
        tmp_path / "s.sock", [line(RESULT_OPEN), line(RESULT_OPEN), line(RESULT_DONE)]
    )
    async with server:
        assert await ControllerClient(str(server.path)).finished("r1") is None
    assert server.asked == ["result r1"] * 3


async def test_finished_returns_the_error_of_a_failed_request(tmp_path: Path) -> None:
    failed = {"ok": True, "state": "failed", "error": "trial_failed"}
    server = scripted(tmp_path / "s.sock", [line(RESULT_OPEN), line(failed)])
    async with server:
        assert await ControllerClient(str(server.path)).finished("r1") == "trial_failed"


async def test_finished_with_unknown_request_is_outcome_unknown(
    lab: Controller, client: ControllerClient
) -> None:
    with pytest.raises(OutcomeUnknown) as caught:
        await client.finished("r1")
    assert caught.value.request == "r1"
    assert len(lab.sent("result")) == 1


async def test_finished_with_a_request_that_becomes_unknown_is_outcome_unknown(
    tmp_path: Path,
) -> None:
    server = scripted(tmp_path / "s.sock", [line(RESULT_OPEN), line(RESULT_UNKNOWN)])
    async with server:
        with pytest.raises(OutcomeUnknown):
            await ControllerClient(str(server.path)).finished("r1")


async def test_finished_with_refusal_is_outcome_unknown(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["result"] = line({"ok": False, "error": "busy"})
    with pytest.raises(OutcomeUnknown):
        await client.finished("r1")
    assert len(lab.sent("result")) == 1


async def test_finished_survives_a_short_silence(tmp_path: Path) -> None:
    server = scripted(tmp_path / "s.sock", [None, b"garbage\n", line(RESULT_DONE)])
    async with server:
        assert await ControllerClient(str(server.path)).finished("r1") is None
    assert len(server.asked) == 3


async def test_finished_gives_up_after_the_silence_limit(
    lab: Controller, client: ControllerClient
) -> None:
    lab.raw["result"] = None
    with (
        patch.object(client_module, "SILENCE_LIMIT", 0.5),
        patch.object(client_module, "JOB_PAUSE", 0.01),
        pytest.raises(OutcomeUnknown) as caught,
    ):
        await client.finished("r1")
    assert caught.value.request == "r1"
    assert isinstance(caught.value.__cause__, Unavailable)
    assert len(lab.sent("result")) > 2


async def test_finished_restarts_the_silence_clock_after_an_answer(tmp_path: Path) -> None:
    replies = [None, None, line(RESULT_OPEN), None, None, line(RESULT_DONE)]
    server = scripted(tmp_path / "s.sock", replies)
    with (
        patch.object(client_module, "SILENCE_LIMIT", 0.5),
        patch.object(client_module, "JOB_PAUSE", 0.01),
    ):
        async with server:
            assert await ControllerClient(str(server.path)).finished("r1") is None
    assert len(server.asked) == 6

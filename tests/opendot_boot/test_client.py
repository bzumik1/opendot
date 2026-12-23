import asyncio
from collections.abc import AsyncIterator
import contextlib
import json
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

from custom_components.opendot_boot import client as client_module
from custom_components.opendot_boot.client import (
    FAIL_COUNT_MAX,
    SEQ_LAST,
    U32_MAX,
    InvalidAnswer,
    Observation,
    ObservationClient,
    Unavailable,
    WrongDevice,
    parse,
)
from custom_components.opendot_boot.const import ANSWER_LIMIT
from tests.opendot_boot.conftest import (
    BOOT_ID,
    FIT,
    KEY,
    OTHER_KEY,
    SYSTEM,
    BootController,
    answer,
    encode,
    observation,
)

MISSING = object()


@pytest.fixture
async def lab(tmp_path: Path) -> AsyncIterator[BootController]:
    async with BootController(tmp_path / "b.sock") as running:
        yield running


@pytest.fixture
def client(lab: BootController) -> ObservationClient:
    return ObservationClient(str(lab.path), KEY)


async def settled(server: BootController) -> int:
    for _ in range(100):
        if server.open == 0:
            break
        await asyncio.sleep(0.01)
    return server.open


def changed(path: tuple[str, ...], value: Any) -> dict[str, Any]:
    document = answer()
    target: Any = document["observation"]
    for step in path[:-1]:
        target = target[step]
    if value is MISSING:
        del target[path[-1]]
    else:
        target[path[-1]] = value
    return document


def test_valid_answer_is_parsed() -> None:
    assert parse(encode(answer()), KEY) == Observation(
        standing="committed",
        boot_id=BOOT_ID,
        slot="a",
        reason="normal",
        fail_count=0,
        boot_seq=5,
        current_seq=5,
        fit_sha256=FIT,
        system_bytes=4096,
        system_sha256=SYSTEM,
    )


@pytest.mark.parametrize("standing", ["committed", "other-slot", "undecided"])
def test_every_standing_is_accepted(standing: str) -> None:
    assert parse(encode(answer(standing=standing)), KEY).standing == standing


@pytest.mark.parametrize("slot", ["a", "b"])
def test_both_slots_are_accepted(slot: str) -> None:
    assert parse(encode(answer(slot=slot)), KEY).slot == slot


@pytest.mark.parametrize("reason", list(client_module.REASONS))
def test_every_reason_is_accepted(reason: str) -> None:
    boot_seq = 0 if reason == "no-record" else 5
    assert parse(encode(answer(reason=reason, boot_seq=boot_seq)), KEY).reason == reason


def test_undecided_without_a_current_record_is_accepted() -> None:
    seen = parse(encode(answer(standing="undecided", current_seq=None)), KEY)
    assert seen.current_seq is None


def test_no_record_with_zero_sequence_is_accepted() -> None:
    seen = parse(
        encode(answer(reason="no-record", boot_seq=0, standing="undecided", current_seq=None)), KEY
    )
    assert seen.boot_seq == 0


@pytest.mark.parametrize(
    ("changes", "field", "expected"),
    [
        ({"fail_count": FAIL_COUNT_MAX}, "fail_count", FAIL_COUNT_MAX),
        ({"boot_seq": 0}, "boot_seq", 0),
        ({"boot_seq": SEQ_LAST}, "boot_seq", SEQ_LAST),
        ({"current_seq": 1}, "current_seq", 1),
        ({"current_seq": SEQ_LAST}, "current_seq", SEQ_LAST),
        (
            {"build": {"fit_sha256": FIT, "system_bytes": U32_MAX, "system_sha256": SYSTEM}},
            "system_bytes",
            U32_MAX,
        ),
        (
            {"build": {"fit_sha256": FIT, "system_bytes": 1, "system_sha256": SYSTEM}},
            "system_bytes",
            1,
        ),
        (
            {
                "build": {
                    "fit_sha256": FIT,
                    "system_bytes": 4096,
                    "system_sha256": "ab" * 8 + "00" * 24,
                }
            },
            "system_sha256",
            "ab" * 8 + "00" * 24,
        ),
    ],
)
def test_boundary_values_are_accepted(changes: dict[str, Any], field: str, expected: Any) -> None:
    assert getattr(parse(encode(answer(**changes)), KEY), field) == expected


def test_empty_answer_is_unavailable() -> None:
    with pytest.raises(Unavailable, match="no answer"):
        parse(b"", KEY)


def test_controller_without_observation_is_unavailable() -> None:
    with pytest.raises(Unavailable, match="no observation"):
        parse(encode({"ok": False, "error": "unavailable"}), KEY)


@pytest.mark.parametrize(
    "document",
    [
        {"ok": False},
        {"ok": False, "error": "other"},
        {"ok": False, "error": 5},
        {"ok": False, "error": "unavailable", "extra": 1},
        {"ok": True},
        {"ok": True, "device": KEY},
        {"ok": True, "observation": observation()},
        {"ok": True, "device": KEY, "observation": observation(), "extra": 1},
        {"ok": 1, "device": KEY, "observation": observation()},
        {"ok": "true", "device": KEY, "observation": observation()},
        {"device": KEY, "observation": observation()},
        {"ok": True, "device": 5, "observation": observation()},
        {"ok": True, "device": KEY.upper(), "observation": observation()},
        {"ok": True, "device": KEY[:-1], "observation": observation()},
        {"ok": True, "device": KEY, "observation": []},
        {"ok": True, "device": KEY, "observation": None},
    ],
    ids=[
        "no-error",
        "other-error",
        "number-error",
        "extra-on-error",
        "bare-ok",
        "no-observation",
        "no-device",
        "extra-field",
        "ok-number",
        "ok-text",
        "no-ok",
        "device-number",
        "device-uppercase",
        "device-short",
        "observation-list",
        "observation-none",
    ],
)
def test_malformed_envelope_is_invalid(document: dict[str, Any]) -> None:
    with pytest.raises(InvalidAnswer):
        parse(encode(document), KEY)


def test_answer_for_another_device_is_the_wrong_device() -> None:
    with pytest.raises(WrongDevice):
        parse(encode(answer(OTHER_KEY)), KEY)


@pytest.mark.parametrize(
    "raw",
    [
        b"a" * (ANSWER_LIMIT + 1),
        b'{"ok": true}',
        b'{"ok": false, "error": "unavailable"}\n\n',
        b'{"ok": false,\n "error": "unavailable"}\n',
        b'{"ok": false, "error": "caf\xc3\xa9"}\n',
        b"not json\n",
        b"\n",
        b"[1]\n",
        b'"x"\n',
        b"null\n",
        b"[" * 4000 + b"\n",
        b'{"ok": true, "ok": true}\n',
        b'{"ok": false, "error": "unavailable", "error": "unavailable"}\n',
    ],
    ids=[
        "oversized",
        "no-newline",
        "two-lines",
        "newline-inside",
        "non-ascii",
        "not-json",
        "empty-line",
        "list",
        "string",
        "null",
        "deeply-nested",
        "repeated-ok",
        "repeated-error",
    ],
)
def test_malformed_line_is_invalid(raw: bytes) -> None:
    with pytest.raises(InvalidAnswer):
        parse(raw, KEY)


def test_answer_exactly_at_the_limit_is_read_as_json() -> None:
    padding = " " * (ANSWER_LIMIT - 1 - len(json.dumps(answer())))
    raw = json.dumps(answer()).encode() + padding.encode() + b"\n"
    assert len(raw) == ANSWER_LIMIT
    assert parse(raw, KEY).slot == "a"


@pytest.mark.parametrize(
    ("path", "value"),
    [
        (("boot_id",), MISSING),
        (("slot",), MISSING),
        (("reason",), MISSING),
        (("fail_count",), MISSING),
        (("boot_seq",), MISSING),
        (("current_seq",), MISSING),
        (("standing",), MISSING),
        (("build",), MISSING),
        (("build", "fit_sha256"), MISSING),
        (("build", "system_bytes"), MISSING),
        (("build", "system_sha256"), MISSING),
        (("extra",), 1),
        (("build", "extra"), 1),
        (("standing",), "other"),
        (("standing",), 1),
        (("standing",), None),
        (("boot_id",), BOOT_ID.upper()),
        (("boot_id",), BOOT_ID[:-1]),
        (("boot_id",), BOOT_ID + "0"),
        (("boot_id",), 5),
        (("slot",), "c"),
        (("slot",), "A"),
        (("slot",), None),
        (("reason",), "unknown"),
        (("reason",), 3),
        (("fail_count",), FAIL_COUNT_MAX + 1),
        (("fail_count",), -1),
        (("fail_count",), True),
        (("fail_count",), "1"),
        (("fail_count",), 1.0),
        (("boot_seq",), -1),
        (("boot_seq",), SEQ_LAST + 1),
        (("boot_seq",), False),
        (("boot_seq",), "5"),
        (("current_seq",), 0),
        (("current_seq",), SEQ_LAST + 1),
        (("current_seq",), True),
        (("current_seq",), "5"),
        (("current_seq",), 5.0),
        (("build",), []),
        (("build",), None),
        (("build", "fit_sha256"), "F0" * 32),
        (("build", "fit_sha256"), FIT[:-1]),
        (("build", "fit_sha256"), 5),
        (("build", "fit_sha256"), "00" * 32),
        (("build", "system_bytes"), 0),
        (("build", "system_bytes"), U32_MAX + 1),
        (("build", "system_bytes"), True),
        (("build", "system_bytes"), "4096"),
        (("build", "system_sha256"), "AB" * 32),
        (("build", "system_sha256"), SYSTEM + "0"),
        (("build", "system_sha256"), None),
        (("build", "system_sha256"), "00" * 8 + "ab" * 24),
        (("build", "system_sha256"), "00" * 32),
    ],
    ids=lambda v: "missing" if v is MISSING else repr(v)[:40],
)
def test_malformed_observation_is_invalid(path: tuple[str, ...], value: Any) -> None:
    with pytest.raises(InvalidAnswer):
        parse(encode(changed(path, value)), KEY)


@pytest.mark.parametrize("standing", ["committed", "other-slot"])
def test_standing_without_a_current_record_is_invalid(standing: str) -> None:
    with pytest.raises(InvalidAnswer, match="current record"):
        parse(encode(answer(standing=standing, current_seq=None)), KEY)


def test_no_record_with_a_boot_sequence_is_invalid() -> None:
    with pytest.raises(InvalidAnswer, match="boot_seq"):
        parse(encode(answer(reason="no-record", boot_seq=1)), KEY)


def test_all_zero_fit_is_an_incomplete_build() -> None:
    with pytest.raises(InvalidAnswer, match="incomplete build"):
        parse(
            encode(
                answer(build={"fit_sha256": "00" * 32, "system_bytes": 1, "system_sha256": SYSTEM})
            ),
            KEY,
        )


def test_error_codes_belong_to_the_exception_types() -> None:
    assert Unavailable.code == "cannot_connect"
    assert InvalidAnswer.code == "invalid_answer"
    assert WrongDevice.code == "wrong_device"


async def test_observe_asks_once_and_returns_the_observation(
    lab: BootController, client: ObservationClient
) -> None:
    seen = await client.observe()
    assert seen.standing == "committed"
    assert seen.boot_id == BOOT_ID
    assert lab.asked == ["observe"]


async def test_observe_with_a_missing_socket_is_unavailable(tmp_path: Path) -> None:
    with pytest.raises(Unavailable):
        await ObservationClient(str(tmp_path / "none.sock"), KEY).observe()


async def test_observe_with_an_immediate_disconnect_is_unavailable(
    lab: BootController, client: ObservationClient
) -> None:
    lab.reply_with = None
    with pytest.raises(Unavailable, match="no answer"):
        await client.observe()


async def test_observe_with_an_oversized_answer_is_invalid(
    lab: BootController, client: ObservationClient
) -> None:
    lab.reply_with = b"a" * (ANSWER_LIMIT * 3)
    with pytest.raises(InvalidAnswer, match="bounded"):
        await client.observe()


async def test_observe_with_answer_for_another_device_is_the_wrong_device(
    lab: BootController, client: ObservationClient
) -> None:
    lab.reply_with = encode(answer(OTHER_KEY))
    with pytest.raises(WrongDevice):
        await client.observe()


async def test_observe_with_garbage_is_invalid(
    lab: BootController, client: ObservationClient
) -> None:
    lab.reply_with = b"garbage\n"
    with pytest.raises(InvalidAnswer):
        await client.observe()


async def silent_server(path: Path) -> tuple[asyncio.Server, asyncio.Event, asyncio.Event]:
    arrived = asyncio.Event()
    quiet = asyncio.Event()

    async def serve(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        await reader.readline()
        arrived.set()
        await reader.read()
        quiet.set()
        writer.close()

    return await asyncio.start_unix_server(serve, path), arrived, quiet


async def stop(server: asyncio.Server) -> None:
    server.close()
    server.close_clients()
    await server.wait_closed()


async def test_observe_times_out_and_closes_the_connection(tmp_path: Path) -> None:
    server, _, quiet = await silent_server(tmp_path / "s.sock")
    try:
        with (
            patch.object(client_module, "PROBE_TIMEOUT", 0.05),
            pytest.raises(Unavailable) as caught,
        ):
            await ObservationClient(str(tmp_path / "s.sock"), KEY).observe()
        assert str(caught.value) == "TimeoutError"
        await asyncio.wait_for(quiet.wait(), 1)
    finally:
        await stop(server)


async def test_observe_closes_the_connection_when_cancelled(tmp_path: Path) -> None:
    server, arrived, quiet = await silent_server(tmp_path / "s.sock")
    try:
        task = asyncio.create_task(ObservationClient(str(tmp_path / "s.sock"), KEY).observe())
        await asyncio.wait_for(arrived.wait(), 1)
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
        await asyncio.wait_for(quiet.wait(), 1)
    finally:
        await stop(server)


@pytest.mark.parametrize(
    "reply",
    [encode(answer()), None, b"garbage\n", b"a" * (ANSWER_LIMIT * 2)],
    ids=["success", "disconnect", "garbage", "oversized"],
)
async def test_connection_is_closed_after_every_outcome(
    lab: BootController, client: ObservationClient, reply: bytes | None
) -> None:
    lab.reply_with = reply
    with contextlib.suppress(Unavailable, InvalidAnswer):
        await client.observe()
    assert await settled(lab) == 0


def fake_connection(reply: bytes) -> tuple[MagicMock, MagicMock]:
    reader = MagicMock()
    reader.readexactly = AsyncMock(side_effect=asyncio.IncompleteReadError(reply, ANSWER_LIMIT + 1))
    writer = MagicMock()
    writer.drain = AsyncMock()
    writer.wait_closed = AsyncMock()
    return reader, writer


def patched(reader: MagicMock, writer: MagicMock) -> Any:
    return patch.object(
        client_module.asyncio, "open_unix_connection", AsyncMock(return_value=(reader, writer))
    )


async def test_unwritten_data_aborts_the_transport(tmp_path: Path) -> None:
    reader, writer = fake_connection(encode(answer()))
    writer.transport.get_write_buffer_size.return_value = 8
    with patched(reader, writer):
        assert (await ObservationClient("x", KEY).observe()).slot == "a"
    writer.transport.abort.assert_called_once_with()
    writer.close.assert_called_once_with()
    writer.wait_closed.assert_awaited_once_with()


async def test_flushed_transport_is_not_aborted() -> None:
    reader, writer = fake_connection(encode(answer()))
    writer.transport.get_write_buffer_size.return_value = 0
    with patched(reader, writer):
        await ObservationClient("x", KEY).observe()
    writer.transport.abort.assert_not_called()
    writer.close.assert_called_once_with()
    writer.wait_closed.assert_awaited_once_with()


async def test_error_from_wait_closed_does_not_mask_the_result() -> None:
    reader, writer = fake_connection(encode(answer()))
    writer.transport.get_write_buffer_size.return_value = 0
    writer.wait_closed = AsyncMock(side_effect=ConnectionResetError("gone"))
    with patched(reader, writer):
        assert (await ObservationClient("x", KEY).observe()).standing == "committed"


async def test_error_from_wait_closed_does_not_mask_an_invalid_answer() -> None:
    reader, writer = fake_connection(b"garbage\n")
    writer.transport.get_write_buffer_size.return_value = 0
    writer.wait_closed = AsyncMock(side_effect=BrokenPipeError())
    with patched(reader, writer), pytest.raises(InvalidAnswer):
        await ObservationClient("x", KEY).observe()


async def test_error_text_falls_back_to_the_type_name(tmp_path: Path) -> None:
    with (
        patch.object(
            client_module.asyncio,
            "open_unix_connection",
            AsyncMock(side_effect=ConnectionRefusedError()),
        ),
        pytest.raises(Unavailable) as caught,
    ):
        await ObservationClient("x", KEY).observe()
    assert str(caught.value) == "ConnectionRefusedError"


async def test_probes_of_one_client_are_serialised(
    lab: BootController, client: ObservationClient
) -> None:
    gate = asyncio.Event()
    running = 0
    most = 0

    async def hold() -> None:
        nonlocal running, most
        running += 1
        most = max(most, running)
        await gate.wait()
        running -= 1

    lab.before = hold
    first = asyncio.create_task(client.observe())
    second = asyncio.create_task(client.observe())
    await asyncio.sleep(0.05)
    assert lab.asked == ["observe"]
    gate.set()
    results = await asyncio.gather(first, second)
    assert [r.standing for r in results] == ["committed", "committed"]
    assert lab.asked == ["observe", "observe"]
    assert most == 1


async def test_the_time_limit_includes_the_wait_for_another_probe(tmp_path: Path) -> None:
    server, arrived, _ = await silent_server(tmp_path / "s.sock")
    probing = ObservationClient(str(tmp_path / "s.sock"), KEY)
    try:
        first = asyncio.create_task(probing.observe())
        await asyncio.wait_for(arrived.wait(), 1)
        with patch.object(client_module, "PROBE_TIMEOUT", 0.05), pytest.raises(Unavailable):
            await asyncio.wait_for(probing.observe(), 1)
        assert not first.done()
        first.cancel()
        with pytest.raises(asyncio.CancelledError):
            await first
    finally:
        await stop(server)


async def test_probe_after_a_timeout_is_not_blocked(tmp_path: Path) -> None:
    path = tmp_path / "s.sock"
    server, _, _ = await silent_server(path)
    probing = ObservationClient(str(path), KEY)
    try:
        with patch.object(client_module, "PROBE_TIMEOUT", 0.05), pytest.raises(Unavailable):
            await probing.observe()
    finally:
        await stop(server)
    async with BootController(path) as healthy:
        assert (await probing.observe()).slot == "a"
        assert healthy.asked == ["observe"]

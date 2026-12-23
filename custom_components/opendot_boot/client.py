import asyncio
from contextlib import suppress
from dataclasses import dataclass
import json
import re
from typing import Any

from .const import ANSWER_LIMIT, PROBE_TIMEOUT

STANDINGS = ["committed", "other-slot", "undecided"]
SLOTS = ("a", "b")
REASONS = (
    "normal",
    "trial",
    "key",
    "trial-failed",
    "trial-load-failed",
    "fallback",
    "fallback-load-failed",
    "manual",
    "both-failing",
    "no-record",
)
FAIL_COUNT_MAX = 15
SEQ_LAST = 0xFFFF_FFFE
U32_MAX = 0xFFFF_FFFF
BOOT_ID = re.compile(r"[0-9a-f]{32}")
SHA256 = re.compile(r"[0-9a-f]{64}")
BUILD_ID_DIGITS = 16


class ProbeError(Exception):
    code: str


class Unavailable(ProbeError):
    code = "cannot_connect"


class InvalidAnswer(ProbeError):
    code = "invalid_answer"


class WrongDevice(ProbeError):
    code = "wrong_device"


@dataclass(frozen=True, kw_only=True, slots=True)
class Observation:
    standing: str
    boot_id: str
    slot: str
    reason: str
    fail_count: int
    boot_seq: int
    current_seq: int | None
    fit_sha256: str
    system_bytes: int
    system_sha256: str


def _unique(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise InvalidAnswer("repeated field")
    return fields


def _fields(value: Any, *names: str) -> list[Any]:
    if type(value) is not dict or value.keys() != set(names):
        raise InvalidAnswer("unexpected fields")
    return [value[name] for name in names]


def _number(value: Any, name: str, first: int, last: int) -> int:
    if type(value) is not int or not first <= value <= last:
        raise InvalidAnswer(f"invalid {name}")
    return value


def _choice(value: Any, name: str, choices: list[str] | tuple[str, ...]) -> str:
    if type(value) is not str or value not in choices:
        raise InvalidAnswer(f"invalid {name}")
    return value


def _hex(value: Any, name: str, pattern: re.Pattern[str]) -> str:
    if type(value) is not str or not pattern.fullmatch(value):
        raise InvalidAnswer(f"invalid {name}")
    return value


def _observation(value: Any) -> Observation:
    boot_id, slot, reason, fail_count, boot_seq, current_seq, standing, build = _fields(
        value,
        "boot_id",
        "slot",
        "reason",
        "fail_count",
        "boot_seq",
        "current_seq",
        "standing",
        "build",
    )
    fit_sha256, system_bytes, system_sha256 = _fields(
        build, "fit_sha256", "system_bytes", "system_sha256"
    )
    if current_seq is not None:
        _number(current_seq, "current_seq", 1, SEQ_LAST)
    seen = Observation(
        standing=_choice(standing, "standing", STANDINGS),
        boot_id=_hex(boot_id, "boot_id", BOOT_ID),
        slot=_choice(slot, "slot", SLOTS),
        reason=_choice(reason, "reason", REASONS),
        fail_count=_number(fail_count, "fail_count", 0, FAIL_COUNT_MAX),
        boot_seq=_number(boot_seq, "boot_seq", 0, SEQ_LAST),
        current_seq=current_seq,
        fit_sha256=_hex(fit_sha256, "fit_sha256", SHA256),
        system_bytes=_number(system_bytes, "system_bytes", 1, U32_MAX),
        system_sha256=_hex(system_sha256, "system_sha256", SHA256),
    )
    if seen.current_seq is None and seen.standing != "undecided":
        raise InvalidAnswer("standing without a current record")
    if seen.reason == "no-record" and seen.boot_seq != 0:
        raise InvalidAnswer("boot_seq without a record")
    if not int(seen.fit_sha256, 16) or not int(seen.system_sha256[:BUILD_ID_DIGITS], 16):
        raise InvalidAnswer("incomplete build")
    return seen


def parse(answer: bytes, public_key: str) -> Observation:
    if not answer:
        raise Unavailable("no answer")
    if len(answer) > ANSWER_LIMIT or answer.find(b"\n") != len(answer) - 1:
        raise InvalidAnswer("not one bounded line")
    try:
        parsed = json.loads(answer.decode("ascii"), object_pairs_hook=_unique)
    except (ValueError, RecursionError) as err:
        raise InvalidAnswer("unreadable answer") from err
    if type(parsed) is not dict or type(parsed.get("ok")) is not bool:
        raise InvalidAnswer("unexpected answer")
    if not parsed["ok"]:
        _, error = _fields(parsed, "ok", "error")
        _choice(error, "error", ("unavailable",))
        raise Unavailable("the controller has no observation")
    _, device, observation = _fields(parsed, "ok", "device", "observation")
    if _hex(device, "device", SHA256) != public_key:
        raise WrongDevice("the answer is for another device")
    return _observation(observation)


class ObservationClient:
    def __init__(self, socket: str, public_key: str) -> None:
        self._socket = socket
        self._public_key = public_key
        self._probing = asyncio.Lock()

    async def _exchange(self) -> bytes:
        reader, writer = await asyncio.open_unix_connection(self._socket, limit=ANSWER_LIMIT)
        try:
            writer.write(b"observe\n")
            await writer.drain()
            return await reader.readexactly(ANSWER_LIMIT + 1)
        except asyncio.IncompleteReadError as err:
            return err.partial
        finally:
            if writer.transport.get_write_buffer_size():
                writer.transport.abort()
            writer.close()
            with suppress(OSError):
                await writer.wait_closed()

    async def observe(self) -> Observation:
        try:
            async with asyncio.timeout(PROBE_TIMEOUT), self._probing:
                answer = await self._exchange()
        except OSError as err:
            raise Unavailable(str(err) or type(err).__name__) from err
        return parse(answer, self._public_key)

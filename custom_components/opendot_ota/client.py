import asyncio
from collections.abc import Callable
from contextlib import suppress
import json
from typing import Any, TypedDict
from uuid import uuid4

from .const import (
    ANSWER_LIMIT,
    ANSWER_TIMEOUT,
    EVIDENCE,
    JOB_PAUSE,
    SEND_ATTEMPTS,
    SEND_PAUSE,
    SILENCE_LIMIT,
)


class Unavailable(Exception):
    pass


class NotSent(Unavailable):
    pass


class Unreadable(Unavailable):
    pass


class OutcomeUnknown(Exception):
    def __init__(self, request: str) -> None:
        super().__init__(request)
        self.request = request


class Refused(Exception):
    def __init__(self, code: str) -> None:
        super().__init__(code)
        self.code = code


class NotAsked(Refused):
    pass


class Running(TypedDict):
    version: str | None
    fit_sha256: str
    slot: str
    reason: str
    committed: bool
    undecided: bool


class Job(TypedDict):
    request: str
    op: str
    version: str
    trial: bool


class Last(TypedDict):
    request: str
    op: str
    version: str
    error: str | None


class UbootJob(TypedDict):
    request: str
    version: str
    trial: bool


class UbootLast(TypedDict):
    request: str
    version: str
    error: str | None


class UbootStatus(TypedDict):
    running: str | None
    slot: str | None
    state: str | None
    offer: str | None
    versions: list[str]
    blocked: list[str]
    job: UbootJob | None
    last: UbootLast | None
    note: str | None


class DeviceStatus(TypedDict):
    id: str
    evidence: str
    reachable: bool
    running: Running | None
    offer: str
    versions: list[str]
    blocked: list[str]
    previous: str | None
    job: Job | None
    last: Last | None
    reverted: bool
    last_trial_refusal: str | None
    note: str | None
    uboot: UbootStatus | None


def _text(value: Any) -> str:
    if not isinstance(value, str):
        raise ValueError("not a text")
    return value


def _name(value: Any) -> str:
    if not (name := _text(value)):
        raise ValueError("an empty name")
    return name


def _flag(value: Any) -> bool:
    if not isinstance(value, bool):
        raise ValueError("not a flag")
    return value


def _names(value: Any) -> list[str]:
    if not isinstance(value, list):
        raise ValueError("not a list")
    return [_name(item) for item in value]


def _optional[T](value: Any, read: Callable[[Any], T]) -> T | None:
    return None if value is None else read(value)


def _evidence(value: Any) -> str:
    if (evidence := _text(value)) not in EVIDENCE:
        raise ValueError("unknown evidence")
    return evidence


def _running(value: Any) -> Running:
    return Running(
        version=_optional(value["version"], _name),
        fit_sha256=_name(value["fit_sha256"]),
        slot=_name(value["slot"]),
        reason=_name(value["reason"]),
        committed=_flag(value["committed"]),
        undecided=_flag(value["undecided"]),
    )


def _job(value: Any) -> Job:
    return Job(
        request=_name(value["request"]),
        op=_name(value["op"]),
        version=_name(value["version"]),
        trial=_flag(value["trial"]),
    )


def _last(value: Any) -> Last:
    return Last(
        request=_name(value["request"]),
        op=_name(value["op"]),
        version=_name(value["version"]),
        error=_optional(value["error"], _name),
    )


def _uboot_job(value: Any) -> UbootJob:
    return UbootJob(
        request=_name(value["request"]),
        version=_name(value["version"]),
        trial=_flag(value["trial"]),
    )


def _uboot_last(value: Any) -> UbootLast:
    return UbootLast(
        request=_name(value["request"]),
        version=_name(value["version"]),
        error=_optional(value["error"], _name),
    )


def _uboot(value: Any) -> UbootStatus:
    return UbootStatus(
        running=_optional(value["running"], _name),
        slot=_optional(value["slot"], _name),
        state=_optional(value["state"], _name),
        offer=_optional(value["offer"], _name),
        versions=_names(value["versions"]),
        blocked=_names(value["blocked"]),
        job=_optional(value["job"], _uboot_job),
        last=_optional(value["last"], _uboot_last),
        note=_optional(value["note"], _name),
    )


def _device(value: Any) -> DeviceStatus:
    return DeviceStatus(
        id=_name(value["id"]),
        evidence=_evidence(value["evidence"]),
        reachable=_flag(value["reachable"]),
        running=_optional(value["running"], _running),
        offer=_name(value["offer"]),
        versions=_names(value["versions"]),
        blocked=_names(value["blocked"]),
        previous=_optional(value["previous"], _name),
        job=_optional(value["job"], _job),
        last=_optional(value["last"], _last),
        reverted=_flag(value["reverted"]),
        last_trial_refusal=_optional(value.get("last_trial_refusal"), _name),
        note=_optional(value["note"], _name),
        uboot=_optional(value.get("uboot"), _uboot),
    )


def parse_devices(answer: dict[str, Any]) -> dict[str, DeviceStatus]:
    try:
        if not isinstance(answer["devices"], list):
            raise ValueError("not a list")
        listed = [_device(value) for value in answer["devices"]]
    except (AttributeError, KeyError, TypeError, ValueError) as err:
        raise Unreadable("unreadable answer") from err
    devices = {device["id"]: device for device in listed}
    if len(devices) != len(listed):
        raise Unreadable("unreadable answer")
    return devices


class ControllerClient:
    def __init__(self, socket: str) -> None:
        self._socket = socket

    async def _exchange(self, line: str) -> bytes:
        deadline = asyncio.get_running_loop().time() + ANSWER_TIMEOUT
        try:
            async with asyncio.timeout_at(deadline):
                reader, writer = await asyncio.open_unix_connection(
                    self._socket, limit=ANSWER_LIMIT
                )
        except (OSError, TimeoutError, ValueError) as err:
            raise NotSent(str(err)) from err
        async with asyncio.timeout_at(deadline):
            try:
                writer.write(f"{line}\n".encode())
                await writer.drain()
                return await reader.readline()
            finally:
                if writer.transport.get_write_buffer_size():
                    writer.transport.abort()
                writer.close()
                with suppress(OSError):
                    await writer.wait_closed()

    async def ask(self, *fields: str) -> dict[str, Any]:
        if any(
            not field or not field.isascii() or any(c.isspace() for c in field) for field in fields
        ):
            raise NotAsked("malformed")
        try:
            answer = await self._exchange(" ".join(fields))
        except (OSError, TimeoutError) as err:
            raise Unavailable(str(err)) from err
        except ValueError as err:
            raise Unreadable(str(err)) from err
        if not answer:
            raise Unavailable("no answer")
        if not answer.endswith(b"\n"):
            raise Unreadable("unreadable answer")
        try:
            parsed = json.loads(answer)
            accepted = parsed["ok"]
            error = None if accepted else parsed["error"]
        except (ValueError, KeyError, TypeError, RecursionError) as err:
            raise Unreadable("unreadable answer") from err
        if accepted is not True and not (accepted is False and isinstance(error, str) and error):
            raise Unreadable("unreadable answer")
        if error == "stopped":
            raise Unavailable("the controller is stopping")
        if error is not None:
            raise Refused(error)
        return dict(parsed)

    async def devices(self) -> dict[str, DeviceStatus]:
        return parse_devices(await self.ask("status"))

    async def send(self, operation: str, *fields: str, request: str | None = None) -> str:
        request = request or uuid4().hex
        for attempt in range(SEND_ATTEMPTS):
            if attempt:
                await asyncio.sleep(SEND_PAUSE)
            try:
                await self.ask(operation, request, *fields)
            except NotSent as err:
                lost = err
            except Unavailable:
                return await self._look_up(request)
            else:
                return request
        raise lost

    async def _look_up(self, request: str) -> str:
        for attempt in range(SEND_ATTEMPTS):
            if attempt:
                await asyncio.sleep(SEND_PAUSE)
            try:
                if await self.knows(request):
                    return request
            except (Unavailable, Refused):
                pass
        raise OutcomeUnknown(request)

    async def _result(self, request: str) -> tuple[str, str | None]:
        answer = await self.ask("result", request)
        try:
            state, error = answer["state"], answer["error"]
        except KeyError as err:
            raise Unreadable("unreadable answer") from err
        if state in ("open", "done", "unknown") and error is None:
            return state, None
        if state == "failed" and isinstance(error, str) and error:
            return state, error
        raise Unreadable("unreadable answer")

    async def knows(self, request: str) -> bool:
        state, _ = await self._result(request)
        return state != "unknown"

    async def finished(self, request: str) -> str | None:
        clock = asyncio.get_running_loop().time
        heard = clock()
        while True:
            try:
                state, error = await self._result(request)
            except Unavailable as err:
                if clock() - heard >= SILENCE_LIMIT:
                    raise OutcomeUnknown(request) from err
            except Refused as err:
                raise OutcomeUnknown(request) from err
            else:
                heard = clock()
                if state == "unknown":
                    raise OutcomeUnknown(request)
                if state != "open":
                    return error
            await asyncio.sleep(JOB_PAUSE)

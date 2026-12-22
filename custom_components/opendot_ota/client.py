import asyncio
import contextlib
import json
from typing import Any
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


def _text(value: Any) -> bool:
    return isinstance(value, str)


def _maybe_text(value: Any) -> bool:
    return value is None or isinstance(value, str)


def _flag(value: Any) -> bool:
    return isinstance(value, bool)


def _texts(value: Any) -> bool:
    return isinstance(value, list) and all(isinstance(item, str) for item in value)


def _fits(value: Any, shape: dict[str, Any]) -> bool:
    return isinstance(value, dict) and all(
        key in value and check(value[key]) for key, check in shape.items()
    )


def _optional(shape: dict[str, Any]) -> Any:
    return lambda value: value is None or _fits(value, shape)


_RUNNING = {"version": _maybe_text, "fit_sha256": _text, "committed": _flag, "reason": _text}
_JOB = {"request": _text, "op": _text, "version": _text, "trial": _flag}
_LAST = {"version": _text, "op": _text, "error": _maybe_text}
_DEVICE = {
    "id": lambda value: _text(value) and bool(value),
    "evidence": lambda value: _text(value) and value in EVIDENCE,
    "reachable": _flag,
    "running": _optional(_RUNNING),
    "offer": _text,
    "versions": _texts,
    "blocked": _texts,
    "previous": _maybe_text,
    "job": _optional(_JOB),
    "last": _optional(_LAST),
    "reverted": _flag,
    "note": _maybe_text,
}


class Unavailable(Exception):
    pass


class NotSent(Unavailable):
    pass


class OutcomeUnknown(Exception):
    def __init__(self, request: str) -> None:
        super().__init__(request)
        self.request = request


class Refused(Exception):
    def __init__(self, code: str) -> None:
        super().__init__(code)
        self.code = code


class ControllerClient:
    def __init__(self, socket: str) -> None:
        self._socket = socket

    async def _exchange(self, line: str) -> bytes:
        try:
            reader, writer = await asyncio.open_unix_connection(self._socket, limit=ANSWER_LIMIT)
        except OSError as err:
            raise NotSent(str(err)) from err
        try:
            writer.write(f"{line}\n".encode())
            await writer.drain()
            return await reader.readline()
        finally:
            writer.close()
            with contextlib.suppress(OSError):
                await writer.wait_closed()

    async def ask(self, *fields: str) -> dict[str, Any]:
        if any(not field or not field.isascii() or any(c.isspace() for c in field) for field in fields):
            raise Refused("malformed")
        try:
            async with asyncio.timeout(ANSWER_TIMEOUT):
                answer = await self._exchange(" ".join(fields))
        except (OSError, TimeoutError, ValueError) as err:
            raise Unavailable(str(err)) from err
        if not answer.endswith(b"\n"):
            raise Unavailable("no answer")
        try:
            parsed = json.loads(answer)
            accepted = parsed["ok"]
            error = None if accepted else parsed["error"]
        except (ValueError, KeyError, TypeError) as err:
            raise Unavailable("unreadable answer") from err
        if accepted is not True and not (accepted is False and isinstance(error, str) and error):
            raise Unavailable("unreadable answer")
        if error == "stopped":
            raise Unavailable("the controller is stopping")
        if error is not None:
            raise Refused(error)
        return parsed

    async def devices(self) -> dict[str, dict[str, Any]]:
        answer = await self.ask("status")
        listed = answer.get("devices")
        if not isinstance(listed, list) or not all(_fits(device, _DEVICE) for device in listed):
            raise Unavailable("unreadable answer")
        devices = {device["id"]: device for device in listed}
        if len(devices) != len(listed):
            raise Unavailable("unreadable answer")
        return devices

    async def send(self, operation: str, *fields: str) -> str:
        request = uuid4().hex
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
            raise Unavailable("unreadable answer") from err
        if state in ("open", "done", "unknown") and error is None:
            return state, None
        if state == "failed" and isinstance(error, str) and error:
            return state, error
        raise Unavailable("unreadable answer")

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

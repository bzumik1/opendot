import asyncio
import json
from typing import Any
from uuid import uuid4

from .const import (
    ANSWER_LIMIT,
    ANSWER_TIMEOUT,
    JOB_PAUSE,
    SEND_ATTEMPTS,
    SEND_PAUSE,
    SILENCE_LIMIT,
)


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
            error = None if accepted else str(parsed["error"])
        except (ValueError, KeyError, TypeError) as err:
            raise Unavailable("unreadable answer") from err
        if error == "stopped":
            raise Unavailable("the controller is stopping")
        if error is not None:
            raise Refused(error)
        return parsed

    async def devices(self) -> dict[str, dict[str, Any]]:
        answer = await self.ask("status")
        return {device["id"]: device for device in answer["devices"]}

    async def send(self, operation: str, *fields: str) -> str:
        request = uuid4().hex
        written = False
        for attempt in range(SEND_ATTEMPTS):
            if attempt:
                await asyncio.sleep(SEND_PAUSE)
            try:
                await self.ask(operation, request, *fields)
            except NotSent as err:
                lost = err
            except Unavailable:
                written = True
            else:
                return request
        if not written:
            raise lost
        try:
            if await self.knows(request):
                return request
        except Unavailable:
            pass
        raise OutcomeUnknown(request)

    async def knows(self, request: str) -> bool:
        return (await self.ask("result", request))["state"] != "unknown"

    async def finished(self, request: str) -> str | None:
        clock = asyncio.get_running_loop().time
        heard = clock()
        while True:
            try:
                answer = await self.ask("result", request)
            except Unavailable as err:
                if clock() - heard >= SILENCE_LIMIT:
                    raise OutcomeUnknown(request) from err
            else:
                heard = clock()
                if answer["state"] != "open":
                    return answer["error"] if answer["state"] != "unknown" else "request_unknown"
            await asyncio.sleep(JOB_PAUSE)

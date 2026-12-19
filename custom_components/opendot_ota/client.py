import asyncio
import json
from typing import Any
from uuid import uuid4

from .const import ANSWER_LIMIT, ANSWER_TIMEOUT, JOB_PAUSE, SEND_ATTEMPTS, SEND_PAUSE


class Unavailable(Exception):
    pass


class Refused(Exception):
    def __init__(self, code: str) -> None:
        super().__init__(code)
        self.code = code


class ControllerClient:
    def __init__(self, socket: str) -> None:
        self._socket = socket

    async def _exchange(self, line: str) -> bytes:
        reader, writer = await asyncio.open_unix_connection(self._socket, limit=ANSWER_LIMIT)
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
            if not accepted:
                raise Refused(str(parsed["error"]))
        except (ValueError, KeyError, TypeError) as err:
            raise Unavailable("unreadable answer") from err
        return parsed

    async def devices(self) -> dict[str, dict[str, Any]]:
        answer = await self.ask("status")
        return {device["id"]: device for device in answer["devices"]}

    async def send(self, operation: str, *fields: str) -> str:
        request = uuid4().hex
        for attempt in range(SEND_ATTEMPTS):
            if attempt:
                await asyncio.sleep(SEND_PAUSE)
            try:
                await self.ask(operation, request, *fields)
            except Unavailable as err:
                lost = err
            else:
                return request
        raise lost

    async def finished(self, request: str) -> str | None:
        while True:
            try:
                answer = await self.ask("result", request)
            except Unavailable:
                answer = {"state": "open"}
            if answer["state"] != "open":
                return answer["error"] if answer["state"] != "unknown" else "request_unknown"
            await asyncio.sleep(JOB_PAUSE)

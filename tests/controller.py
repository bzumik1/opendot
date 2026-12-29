import asyncio
from collections.abc import Awaitable, Callable
import json
from pathlib import Path
from typing import Any, Self

type Reply = bytes | None
type Answer = Callable[[str], Awaitable[Reply]]


def line(value: Any) -> bytes:
    return json.dumps(value).encode() + b"\n"


class SocketController:
    def __init__(self, path: Path, answer: Answer) -> None:
        self.path = path
        self.answer = answer
        self.asked: list[str] = []
        self.open = 0
        self._server: asyncio.Server | None = None

    async def __aenter__(self) -> Self:
        await self.start()
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.stop()

    async def start(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._server = await asyncio.start_unix_server(self._serve, self.path)

    async def stop(self) -> None:
        if self._server is not None:
            self._server.close()
            self._server.close_clients()
            await self._server.wait_closed()
            self._server = None
            self.path.unlink(missing_ok=True)

    async def _serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        self.open += 1
        try:
            if not (received := await reader.readline()):
                return
            request = received.decode().strip()
            self.asked.append(request)
            if (reply := await self.answer(request)) is not None:
                writer.write(reply)
                await writer.drain()
        except ConnectionError:
            pass
        finally:
            self.open -= 1
            writer.close()

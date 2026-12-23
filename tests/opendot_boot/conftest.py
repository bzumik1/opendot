from collections.abc import AsyncIterator, Awaitable, Callable
from datetime import timedelta
import json
from pathlib import Path
from typing import Any

from freezegun.api import FrozenDateTimeFactory
import pytest
from pytest_homeassistant.common import MockConfigEntry, async_fire_time_changed

from custom_components.opendot_boot.const import CONF_PUBLIC_KEY, DOMAIN, SOCKET_DIRECTORY
from homeassistant.const import CONF_NAME
from homeassistant.core import HomeAssistant
from tests.controller import SocketController

KEY = "ab" * 32
OTHER_KEY = "cd" * 32
BOOT_ID = "0123456789abcdef" * 2
FIT = "f0" * 32
SYSTEM = "12" * 32
NAME = "bench"
SENSOR = "sensor.opendot_bench_boot"


def observation(**changes: Any) -> dict[str, Any]:
    return {
        "boot_id": BOOT_ID,
        "slot": "a",
        "reason": "normal",
        "fail_count": 0,
        "boot_seq": 5,
        "current_seq": 5,
        "standing": "committed",
        "build": {"fit_sha256": FIT, "system_bytes": 4096, "system_sha256": SYSTEM},
    } | changes


def answer(key: str = KEY, **changes: Any) -> dict[str, Any]:
    return {"ok": True, "device": key, "observation": observation(**changes)}


def encode(value: Any) -> bytes:
    return json.dumps(value).encode() + b"\n"


class BootController(SocketController):
    def __init__(self, path: Path) -> None:
        super().__init__(path, self.reply)
        self.reply_with: bytes | None = encode(answer())
        self.before: Callable[[], Awaitable[None]] | None = None

    async def reply(self, _: str) -> bytes | None:
        if self.before is not None:
            await self.before()
        return self.reply_with


def socket_file(hass: HomeAssistant, name: str = NAME) -> Path:
    return Path(hass.config.path(SOCKET_DIRECTORY, f"{name}.sock"))


@pytest.fixture
async def controller(hass: HomeAssistant) -> AsyncIterator[BootController]:
    async with BootController(socket_file(hass)) as running:
        yield running


def make_entry(
    name: str = NAME, key: str = KEY, title: str | None = None, unique_id: str | None = None
) -> MockConfigEntry:
    return MockConfigEntry(
        domain=DOMAIN,
        title=title or f"OpenDot {name}",
        unique_id=unique_id or key,
        data={CONF_NAME: name, CONF_PUBLIC_KEY: key},
    )


@pytest.fixture
async def entry(hass: HomeAssistant, controller: BootController) -> MockConfigEntry:
    added = make_entry()
    added.add_to_hass(hass)
    assert await hass.config_entries.async_setup(added.entry_id)
    await hass.async_block_till_done()
    return added


async def refresh(hass: HomeAssistant, freezer: FrozenDateTimeFactory, seconds: int = 61) -> None:
    freezer.tick(timedelta(seconds=seconds))
    async_fire_time_changed(hass)
    await hass.async_block_till_done(wait_background_tasks=True)

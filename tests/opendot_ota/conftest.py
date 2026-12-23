from collections.abc import AsyncIterator
from datetime import timedelta
from pathlib import Path
from typing import Any

from freezegun.api import FrozenDateTimeFactory
import pytest
from pytest_homeassistant.common import MockConfigEntry, async_fire_time_changed

from custom_components.opendot_ota.const import DOMAIN, SOCKET
from homeassistant.core import HomeAssistant
from tests.controller import SocketController, line

FIT = "f0" * 32


def status(name: str = "one", **changes: Any) -> dict[str, Any]:
    return {
        "id": name,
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
        "previous": None,
        "job": None,
        "last": None,
        "reverted": False,
        "last_trial_refusal": None,
        "note": None,
    } | changes


class Controller(SocketController):
    def __init__(self, path: Path) -> None:
        super().__init__(path, self.reply)
        self.devices: list[Any] = [status("one"), status("two")]
        self.results: dict[str, dict[str, Any]] = {}
        self.outcome: dict[str, Any] = {"ok": True, "state": "done", "error": None}
        self.refusal: str | None = None
        self.raw: dict[str, bytes | None] = {}

    def sent(self, operation: str) -> list[list[str]]:
        return [asked.split() for asked in self.asked if asked.split()[0] == operation]

    async def reply(self, request: str) -> bytes | None:
        operation, *fields = request.split()
        if operation in self.raw:
            return self.raw[operation]
        if operation == "status":
            return line({"ok": True, "devices": self.devices})
        if operation == "result":
            unknown = {"ok": True, "state": "unknown", "error": None}
            return line(self.results.get(fields[0], unknown))
        if self.refusal is not None:
            return line({"ok": False, "error": self.refusal})
        self.results[fields[0]] = self.outcome
        return line({"ok": True})


@pytest.fixture
async def controller(hass: HomeAssistant) -> AsyncIterator[Controller]:
    async with Controller(Path(hass.config.path(*SOCKET))) as running:
        yield running


@pytest.fixture
async def entry(hass: HomeAssistant, controller: Controller) -> MockConfigEntry:
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert await hass.config_entries.async_setup(added.entry_id)
    await hass.async_block_till_done()
    return added


async def refresh(hass: HomeAssistant, freezer: FrozenDateTimeFactory, seconds: int = 11) -> None:
    freezer.tick(timedelta(seconds=seconds))
    async_fire_time_changed(hass)
    await hass.async_block_till_done(wait_background_tasks=True)

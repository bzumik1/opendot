import logging

from freezegun.api import FrozenDateTimeFactory
import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_boot.const import DOMAIN, POLL_INTERVAL
from homeassistant.core import HomeAssistant
from homeassistant.helpers.update_coordinator import UpdateFailed
from tests.opendot_boot.conftest import (
    OTHER_KEY,
    SENSOR,
    BootController,
    answer,
    encode,
    refresh,
)


def state_of(hass: HomeAssistant) -> str:
    state = hass.states.get(SENSOR)
    assert state is not None
    return state.state


async def test_poll_interval_is_one_minute(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    assert entry.runtime_data.update_interval == POLL_INTERVAL
    assert POLL_INTERVAL.total_seconds() == 60


async def test_controller_loss_makes_the_sensor_unavailable_and_recovery_restores_it(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: BootController,
    freezer: FrozenDateTimeFactory,
    caplog: pytest.LogCaptureFixture,
) -> None:
    caplog.set_level(logging.INFO, "homeassistant.helpers.update_coordinator")
    await controller.stop()
    await refresh(hass, freezer)
    await refresh(hass, freezer)
    assert state_of(hass) == "unavailable"
    assert len([r for r in caplog.records if "Error fetching" in r.getMessage()]) == 1
    await controller.start()
    await refresh(hass, freezer)
    await refresh(hass, freezer)
    assert state_of(hass) == "committed"
    assert len([r for r in caplog.records if "data recovered" in r.getMessage()]) == 1
    assert len([r for r in caplog.records if "Error fetching" in r.getMessage()]) == 1


@pytest.mark.parametrize(
    ("reply", "key"),
    [
        (None, "cannot_connect"),
        (b"garbage\n", "invalid_answer"),
        (encode(answer(OTHER_KEY)), "wrong_device"),
        (encode({"ok": False, "error": "unavailable"}), "cannot_connect"),
    ],
    ids=["disconnect", "garbage", "wrong-device", "unavailable"],
)
async def test_failed_refresh_carries_the_translation_key_of_the_probe_error(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: BootController,
    freezer: FrozenDateTimeFactory,
    reply: bytes | None,
    key: str,
) -> None:
    controller.reply_with = reply
    await refresh(hass, freezer)
    error = entry.runtime_data.last_exception
    assert isinstance(error, UpdateFailed)
    assert error.translation_domain == DOMAIN
    assert error.translation_key == key
    assert state_of(hass) == "unavailable"


async def test_changed_standing_reaches_the_sensor(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: BootController,
    freezer: FrozenDateTimeFactory,
) -> None:
    controller.reply_with = encode(answer(standing="other-slot", slot="b"))
    await refresh(hass, freezer)
    assert state_of(hass) == "other-slot"
    controller.reply_with = encode(answer(standing="undecided", current_seq=None))
    await refresh(hass, freezer)
    assert state_of(hass) == "undecided"

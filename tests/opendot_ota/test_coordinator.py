from datetime import timedelta
import logging
from unittest.mock import patch

from freezegun.api import FrozenDateTimeFactory
import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota import coordinator as coordinator_module
from custom_components.opendot_ota.const import DOMAIN, IDLE_INTERVAL, JOB_INTERVAL
from homeassistant.core import HomeAssistant
from homeassistant.helpers import device_registry as dr, entity_registry as er
from homeassistant.helpers.update_coordinator import UpdateFailed
from tests.opendot_ota.conftest import Controller, refresh, status

JOB = {"request": "r1", "op": "install", "version": "1.1", "trial": True}


def state_of(hass: HomeAssistant, entity_id: str) -> str:
    state = hass.states.get(entity_id)
    assert state is not None
    return state.state


def device_ids(hass: HomeAssistant, entry: MockConfigEntry) -> set[str]:
    registry = dr.async_get(hass)
    return {
        identifier
        for device in dr.async_entries_for_config_entry(registry, entry.entry_id)
        for domain, identifier in device.identifiers
        if domain == DOMAIN
    }


def entity_ids(hass: HomeAssistant, entry: MockConfigEntry) -> set[str]:
    registry = er.async_get(hass)
    return {e.entity_id for e in er.async_entries_for_config_entry(registry, entry.entry_id)}


async def test_loss_of_the_controller_makes_entities_unavailable_and_recovery_restores_them(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    caplog: pytest.LogCaptureFixture,
) -> None:
    caplog.set_level(logging.INFO, "homeassistant.helpers.update_coordinator")
    await controller.stop()
    await refresh(hass, freezer)
    await refresh(hass, freezer)
    assert state_of(hass, "update.one") == "unavailable"
    assert state_of(hass, "update.two") == "unavailable"
    failures = [r for r in caplog.records if "Error fetching opendot_ota data" in r.getMessage()]
    assert len(failures) == 1
    await controller.start()
    await refresh(hass, freezer)
    await refresh(hass, freezer)
    assert state_of(hass, "update.one") == "on"
    assert state_of(hass, "update.two") == "on"
    recoveries = [r for r in caplog.records if "data recovered" in r.getMessage()]
    assert len(recoveries) == 1
    assert (
        len([r for r in caplog.records if "Error fetching opendot_ota data" in r.getMessage()]) == 1
    )


async def test_failed_refresh_carries_a_translated_error(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    await controller.stop()
    await refresh(hass, freezer)
    error = entry.runtime_data.last_exception
    assert isinstance(error, UpdateFailed)
    assert error.translation_domain == DOMAIN
    assert error.translation_key == "controller_unavailable"
    assert entry.runtime_data.last_update_success is False


async def test_malformed_answer_after_setup_makes_entities_unavailable_without_exception(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    caplog: pytest.LogCaptureFixture,
) -> None:
    controller.devices = [{"id": "one"}, 5]
    await refresh(hass, freezer)
    assert state_of(hass, "update.one") == "unavailable"
    assert state_of(hass, "update.two") == "unavailable"
    errors = [r.getMessage() for r in caplog.records if r.levelno >= logging.ERROR]
    said = "sent an answer that cannot be read"
    assert errors == [f"Error fetching opendot_ota data: The OpenDot OTA controller {said}"]
    error = entry.runtime_data.last_exception
    assert isinstance(error, UpdateFailed)
    assert error.translation_key == "controller_unreadable"
    controller.devices = [status("one"), status("two")]
    await refresh(hass, freezer)
    assert state_of(hass, "update.one") == "on"


async def test_update_interval_follows_open_jobs(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    assert entry.runtime_data.update_interval == IDLE_INTERVAL == timedelta(seconds=10)
    controller.devices = [status("one", job=JOB), status("two")]
    await refresh(hass, freezer)
    assert entry.runtime_data.update_interval == JOB_INTERVAL == timedelta(seconds=1)
    controller.devices = [status("one"), status("two")]
    await refresh(hass, freezer, 2)
    assert entry.runtime_data.update_interval == IDLE_INTERVAL


async def test_update_interval_is_fast_while_any_device_has_a_job_on_first_refresh(
    hass: HomeAssistant, controller: Controller
) -> None:
    controller.devices = [status("one"), status("two", job=JOB)]
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert await hass.config_entries.async_setup(added.entry_id)
    assert added.runtime_data.update_interval == JOB_INTERVAL


async def test_new_device_gets_entities(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    controller.devices = [status("one"), status("two"), status("three")]
    await refresh(hass, freezer)
    assert state_of(hass, "update.three") == "on"
    assert hass.states.get("sensor.three_last_request") is not None
    assert device_ids(hass, entry) == {"one", "two", "three"}
    assert len([e for e in entity_ids(hass, entry) if e.startswith("update.")]) == 3


async def test_device_that_disappears_is_removed_from_both_registries(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    controller.devices = [status("one")]
    await refresh(hass, freezer)
    assert device_ids(hass, entry) == {"one"}
    assert entity_ids(hass, entry) == {"update.one", "sensor.one_last_request"}
    assert hass.states.get("update.two") is None
    assert state_of(hass, "update.one") == "on"


async def test_empty_list_removes_every_device(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    controller.devices = []
    await refresh(hass, freezer)
    assert device_ids(hass, entry) == set()
    assert entity_ids(hass, entry) == set()


async def test_device_of_another_config_entry_stays_when_a_device_disappears(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    foreign = MockConfigEntry(domain="other_integration")
    foreign.add_to_hass(hass)
    kept = dr.async_get(hass).async_get_or_create(
        config_entry_id=foreign.entry_id, identifiers={("other_integration", "x")}
    )
    controller.devices = []
    await refresh(hass, freezer)
    assert dr.async_get(hass).async_get(kept.id) is not None


async def test_stale_device_is_removed_on_the_first_refresh_after_a_restart(
    hass: HomeAssistant, controller: Controller
) -> None:
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    registry = dr.async_get(hass)
    ghost = registry.async_get_or_create(
        config_entry_id=added.entry_id, identifiers={(DOMAIN, "ghost")}
    )
    kept = registry.async_get_or_create(
        config_entry_id=added.entry_id, identifiers={(DOMAIN, "one")}
    )
    assert await hass.config_entries.async_setup(added.entry_id)
    await hass.async_block_till_done()
    assert registry.async_get(ghost.id) is None
    assert registry.async_get(kept.id) is not None
    assert device_ids(hass, added) == {"one", "two"}


@pytest.mark.parametrize("failure", ["stopped", "malformed"])
async def test_nothing_is_removed_when_the_refresh_fails(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    failure: str,
) -> None:
    if failure == "stopped":
        await controller.stop()
    else:
        controller.devices = [{"id": "one"}]
    await refresh(hass, freezer)
    assert entry.runtime_data.last_update_success is False
    assert device_ids(hass, entry) == {"one", "two"}
    assert {"update.one", "update.two"} <= entity_ids(hass, entry)


async def test_device_that_returns_is_added_again(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    controller.devices = [status("one")]
    await refresh(hass, freezer)
    assert hass.states.get("update.two") is None
    controller.devices = [status("one"), status("two")]
    await refresh(hass, freezer)
    assert state_of(hass, "update.two") == "on"
    assert device_ids(hass, entry) == {"one", "two"}


async def test_messages_are_loaded_in_the_language_of_home_assistant(
    hass: HomeAssistant, controller: Controller
) -> None:
    hass.config.language = "cs"
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    with patch.object(
        coordinator_module,
        "async_get_translations",
        wraps=coordinator_module.async_get_translations,
    ) as loader:
        assert await hass.config_entries.async_setup(added.entry_id)
    loader.assert_called_once_with(hass, "cs", "entity", {DOMAIN})
    assert added.runtime_data.messages["device_silent"] == "The device does not answer."
    assert added.runtime_data.messages["install_failed"].startswith("Last install of {version}")


async def test_messages_follow_a_changed_language_on_the_next_refresh(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    freezer: FrozenDateTimeFactory,
) -> None:
    hass.config.language = "de"
    with patch.object(
        coordinator_module,
        "async_get_translations",
        wraps=coordinator_module.async_get_translations,
    ) as loader:
        await refresh(hass, freezer)
    loader.assert_called_once_with(hass, "de", "entity", {DOMAIN})
    assert set(entry.runtime_data.messages) >= {"simulated_device", "recovery_required"}


async def test_messages_keep_only_the_release_note_texts(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    messages = entry.runtime_data.messages
    assert "simulated_device" in messages
    assert all("." not in key for key in messages)
    assert "Last request" not in messages.values()

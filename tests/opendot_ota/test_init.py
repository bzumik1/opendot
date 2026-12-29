import asyncio
import importlib
from typing import Any

from freezegun.api import FrozenDateTimeFactory
import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota.const import DOMAIN
from homeassistant.config_entries import ConfigEntryState, OperationNotAllowed
from homeassistant.core import HomeAssistant
from homeassistant.helpers import (
    device_registry as dr,
    entity_registry as er,
    issue_registry as ir,
)
from homeassistant.setup import async_setup_component
from tests.controller import line
from tests.opendot_ota.conftest import Controller, refresh


async def test_setup_and_unload(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    assert entry.state is ConfigEntryState.LOADED
    state = hass.states.get("update.one")
    assert state is not None
    assert state.state == "on"
    assert await hass.config_entries.async_unload(entry.entry_id)
    assert entry.state is ConfigEntryState.NOT_LOADED


async def test_setup_registers_entities_for_every_device(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    for entity_id in ("update.one", "update.two", "sensor.one_last_request"):
        assert hass.states.get(entity_id) is not None


async def test_setup_registers_the_actions(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    for name in ("rollback", "allow_retry", "abandon"):
        assert hass.services.has_service(DOMAIN, name)


async def add_without_controller(hass: HomeAssistant) -> MockConfigEntry:
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert await hass.config_entries.async_setup(added.entry_id)
    await hass.async_block_till_done()
    return added


def fetch_errors(caplog: pytest.LogCaptureFixture) -> list[str]:
    return [r.getMessage() for r in caplog.records if r.getMessage().startswith("Error fetching")]


async def test_controller_away_at_start_is_found_by_the_next_poll(
    hass: HomeAssistant,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    caplog: pytest.LogCaptureFixture,
) -> None:
    await controller.stop()
    added = await add_without_controller(hass)
    assert added.state is ConfigEntryState.LOADED
    assert hass.states.get("update.one") is None
    for _ in range(30):
        await refresh(hass, freezer)
    assert len(fetch_errors(caplog)) == 1
    await controller.start()
    await refresh(hass, freezer)
    for entity_id in ("update.one", "update.two", "sensor.one_last_request"):
        state = hass.states.get(entity_id)
        assert state is not None
        assert state.state != "unavailable"


async def test_without_polling_the_setup_is_retried_until_the_controller_is_back(
    hass: HomeAssistant, controller: Controller, freezer: FrozenDateTimeFactory
) -> None:
    await controller.stop()
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={}, pref_disable_polling=True)
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert added.state is ConfigEntryState.SETUP_RETRY
    await controller.start()
    await refresh(hass, freezer)
    assert added.state is ConfigEntryState.LOADED
    assert hass.states.get("update.one") is not None


async def switch_polling_off_while_it_loads(
    hass: HomeAssistant, reached: asyncio.Event, release: asyncio.Event
) -> MockConfigEntry:
    assert await async_setup_component(hass, DOMAIN, {})
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    setting_up = hass.async_create_task(hass.config_entries.async_setup(added.entry_id))
    await reached.wait()
    assert added.state is ConfigEntryState.SETUP_IN_PROGRESS
    hass.config_entries.async_update_entry(added, pref_disable_polling=True)
    release.set()
    await setting_up
    await hass.async_block_till_done()
    return added


async def test_polling_switched_off_during_the_first_request_leaves_a_retry(
    hass: HomeAssistant, controller: Controller, freezer: FrozenDateTimeFactory
) -> None:
    asked = asyncio.Event()
    release = asyncio.Event()
    reply = controller.answer

    async def hang_up(request: str) -> bytes | None:
        asked.set()
        await release.wait()
        return None

    controller.answer = hang_up
    added = await switch_polling_off_while_it_loads(hass, asked, release)
    assert added.state is ConfigEntryState.SETUP_RETRY
    controller.answer = reply
    await refresh(hass, freezer)
    assert added.state is ConfigEntryState.LOADED
    assert hass.states.get("update.one") is not None


@pytest.mark.parametrize("platform", ["sensor", "update"])
async def test_polling_switched_off_while_the_platforms_load_leaves_a_retry(
    hass: HomeAssistant,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    monkeypatch: pytest.MonkeyPatch,
    platform: str,
) -> None:
    await controller.stop()
    loading = asyncio.Event()
    release = asyncio.Event()
    module = importlib.import_module(f"custom_components.opendot_ota.{platform}")
    load = module.async_setup_entry

    async def wait_and_load(*args: Any) -> None:
        loading.set()
        await release.wait()
        await load(*args)

    monkeypatch.setattr(module, "async_setup_entry", wait_and_load)
    added = await switch_polling_off_while_it_loads(hass, loading, release)
    assert added.state is ConfigEntryState.SETUP_RETRY
    await controller.start()
    await refresh(hass, freezer)
    assert added.state is ConfigEntryState.LOADED
    assert hass.states.get("update.one") is not None


@pytest.mark.parametrize("away", [False, True], ids=["answering", "away"])
@pytest.mark.parametrize(("first", "second"), [("sensor", "update"), ("update", "sensor")])
async def test_polling_switched_off_and_on_while_the_platforms_load_keeps_a_poll_planned(
    hass: HomeAssistant,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    monkeypatch: pytest.MonkeyPatch,
    first: str,
    second: str,
    away: bool,
) -> None:
    if away:
        await controller.stop()
    loading = {name: asyncio.Event() for name in (first, second)}
    release = {name: asyncio.Event() for name in (first, second)}
    loaded = asyncio.Event()

    def held(name: str) -> None:
        module = importlib.import_module(f"custom_components.opendot_ota.{name}")
        load = module.async_setup_entry

        async def wait_and_load(*args: Any) -> None:
            loading[name].set()
            await release[name].wait()
            await load(*args)
            if name == first:
                loaded.set()

        monkeypatch.setattr(module, "async_setup_entry", wait_and_load)

    held(first)
    held(second)
    assert await async_setup_component(hass, DOMAIN, {})
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    setting_up = hass.async_create_task(hass.config_entries.async_setup(added.entry_id))
    await loading[first].wait()
    await loading[second].wait()
    freezer.tick(1)
    hass.config_entries.async_update_entry(added, pref_disable_polling=True)
    release[first].set()
    await loaded.wait()
    freezer.tick(1)
    hass.config_entries.async_update_entry(added, pref_disable_polling=False)
    release[second].set()
    assert await setting_up
    await hass.async_block_till_done()
    if away:
        await controller.start()
    controller.asked.clear()
    await refresh(hass, freezer)
    await refresh(hass, freezer)
    assert controller.sent("status")
    state = hass.states.get("update.one")
    assert state is not None
    assert state.state == "on"


async def test_polling_switched_off_during_the_extra_poll_leaves_a_retry(
    hass: HomeAssistant,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    loading = asyncio.Event()
    release = asyncio.Event()
    asked = asyncio.Event()
    hang_up_now = asyncio.Event()
    reply = controller.answer
    module = importlib.import_module("custom_components.opendot_ota.update")
    load = module.async_setup_entry

    async def wait_and_load(*args: Any) -> None:
        loading.set()
        await release.wait()
        await load(*args)

    async def hang_up(request: str) -> bytes | None:
        asked.set()
        await hang_up_now.wait()
        return None

    monkeypatch.setattr(module, "async_setup_entry", wait_and_load)
    assert await async_setup_component(hass, DOMAIN, {})
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    setting_up = hass.async_create_task(hass.config_entries.async_setup(added.entry_id))
    await loading.wait()
    freezer.tick(1)
    hass.config_entries.async_update_entry(added, title="Renamed")
    controller.answer = hang_up
    release.set()
    await asked.wait()
    hass.config_entries.async_update_entry(added, pref_disable_polling=True)
    hang_up_now.set()
    await setting_up
    await hass.async_block_till_done()
    assert added.state is ConfigEntryState.SETUP_RETRY
    controller.answer = reply
    await refresh(hass, freezer)
    assert added.state is ConfigEntryState.LOADED
    assert hass.states.get("update.one") is not None


async def test_polling_switched_off_during_a_good_first_request_keeps_the_entry_loaded(
    hass: HomeAssistant, controller: Controller
) -> None:
    asked = asyncio.Event()
    release = asyncio.Event()
    reply = controller.answer

    async def wait_and_reply(request: str) -> bytes | None:
        asked.set()
        await release.wait()
        return await reply(request)

    controller.answer = wait_and_reply
    added = await switch_polling_off_while_it_loads(hass, asked, release)
    assert added.state is ConfigEntryState.LOADED
    assert hass.states.get("update.one") is not None
    assert len(controller.sent("status")) == 1


@pytest.mark.parametrize(
    ("answer", "said"),
    [
        (line({"ok": True, "devices": [{"id": "x"}]}), "sent an answer that cannot be read"),
        (b'{"ok": tr', "sent an answer that cannot be read"),
        (b"\xff\n", "sent an answer that cannot be read"),
        (
            line({"ok": False, "error": "unknown_operation"}),
            "refused the status request: unknown_operation",
        ),
        (b"", "does not answer"),
    ],
    ids=["malformed", "cut-off", "garbage", "refused", "hung-up"],
)
async def test_an_unusable_answer_at_start_is_logged_once_and_polled_past(
    hass: HomeAssistant,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    caplog: pytest.LogCaptureFixture,
    answer: bytes,
    said: str,
) -> None:
    controller.raw["status"] = answer
    added = await add_without_controller(hass)
    await refresh(hass, freezer)
    await refresh(hass, freezer)
    assert added.state is ConfigEntryState.LOADED
    assert added.runtime_data.last_update_success is False
    assert fetch_errors(caplog) == [
        f"Error fetching opendot_ota data: The OpenDot OTA controller {said}"
    ]
    del controller.raw["status"]
    await refresh(hass, freezer)
    assert hass.states.get("update.one") is not None


async def test_known_devices_keep_their_settings_while_the_controller_is_away(
    hass: HomeAssistant, controller: Controller, freezer: FrozenDateTimeFactory
) -> None:
    await controller.stop()
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    devices = dr.async_get(hass)
    entities = er.async_get(hass)
    kept = devices.async_get_or_create(
        config_entry_id=added.entry_id, identifiers={(DOMAIN, "one")}
    )
    devices.async_update_device(kept.id, name_by_user="Kitchen")
    gone = devices.async_get_or_create(
        config_entry_id=added.entry_id, identifiers={(DOMAIN, "ghost")}
    )
    known = entities.async_get_or_create(
        "update", DOMAIN, "one", config_entry=added, device_id=kept.id, suggested_object_id="mine"
    )
    entities.async_update_entity(known.entity_id, name="My Echo")
    assert await hass.config_entries.async_setup(added.entry_id)
    await refresh(hass, freezer)
    assert added.state is ConfigEntryState.LOADED
    assert devices.async_get(gone.id) is not None
    assert devices.async_get(kept.id) is not None
    assert entities.async_get("update.mine") is not None
    await controller.start()
    await refresh(hass, freezer)
    assert devices.async_get(gone.id) is None
    device = devices.async_get(kept.id)
    assert device is not None
    assert device.name_by_user == "Kitchen"
    entity = entities.async_get("update.mine")
    assert entity is not None
    assert entity.name == "My Echo"
    state = hass.states.get("update.mine")
    assert state is not None
    assert state.state == "on"


async def test_unload_and_reload_while_the_first_request_hangs(
    hass: HomeAssistant, controller: Controller, freezer: FrozenDateTimeFactory
) -> None:
    asked = asyncio.Event()
    release = asyncio.Event()
    reply = controller.answer

    async def hang(request: str) -> bytes | None:
        asked.set()
        await release.wait()
        return await reply(request)

    controller.answer = hang
    assert await async_setup_component(hass, DOMAIN, {})
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    setting_up = hass.async_create_task(hass.config_entries.async_setup(added.entry_id))
    await asked.wait()
    with pytest.raises(OperationNotAllowed):
        await hass.config_entries.async_unload(added.entry_id)
    reloading = hass.async_create_task(hass.config_entries.async_reload(added.entry_id))
    await asyncio.sleep(0)
    assert not reloading.done()
    release.set()
    assert await setting_up
    assert await reloading
    assert added.state is ConfigEntryState.LOADED
    assert hass.states.get("update.one") is not None
    assert await hass.config_entries.async_unload(added.entry_id)
    await hass.async_block_till_done()
    controller.asked.clear()
    await refresh(hass, freezer)
    await refresh(hass, freezer)
    assert controller.asked == []


async def test_setup_makes_open_unknown_issues_closable(
    hass: HomeAssistant, controller: Controller
) -> None:
    ir.async_create_issue(
        hass,
        DOMAIN,
        "outcome_unknown_r1",
        data={"device": "one", "label": "install 1.1", "request": "r1"},
        is_fixable=False,
        is_persistent=True,
        severity=ir.IssueSeverity.WARNING,
        translation_key="outcome_unknown",
        translation_placeholders={"device": "one", "request": "install 1.1"},
    )
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert await hass.config_entries.async_setup(added.entry_id)
    issue = ir.async_get(hass).async_get_issue(DOMAIN, "outcome_unknown_r1")
    assert issue is not None
    assert issue.is_fixable is True


async def test_reload_restores_the_entities(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    assert await hass.config_entries.async_unload(entry.entry_id)
    await hass.async_block_till_done()
    state = hass.states.get("update.one")
    assert state is not None
    assert state.state == "unavailable"
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    state = hass.states.get("update.one")
    assert state is not None
    assert state.state == "on"


async def test_yaml_configuration_is_reported_as_unsupported(
    hass: HomeAssistant, caplog: pytest.LogCaptureFixture
) -> None:
    await async_setup_component(hass, DOMAIN, {DOMAIN: {"extra": 1}})
    assert "opendot_ota integration does not support YAML setup" in caplog.text
    assert hass.config_entries.async_entries(DOMAIN) == []

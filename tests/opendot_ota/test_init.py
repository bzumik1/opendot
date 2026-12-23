import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota.const import DOMAIN
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.helpers import issue_registry as ir
from homeassistant.setup import async_setup_component
from tests.opendot_ota.conftest import Controller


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


async def test_setup_without_controller_is_retried(hass: HomeAssistant) -> None:
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert added.state is ConfigEntryState.SETUP_RETRY


async def test_setup_with_malformed_answer_is_retried(
    hass: HomeAssistant, controller: Controller
) -> None:
    controller.devices = [{"id": "x"}]
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert added.state is ConfigEntryState.SETUP_RETRY


async def test_setup_retry_succeeds_when_the_controller_appears(
    hass: HomeAssistant, controller: Controller
) -> None:
    await controller.stop()
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    await controller.start()
    await hass.config_entries.async_reload(added.entry_id)
    await hass.async_block_till_done()
    assert added.state is ConfigEntryState.LOADED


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

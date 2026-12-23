from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_boot.const import DOMAIN
from homeassistant.components.sensor import SensorDeviceClass
from homeassistant.const import ATTR_DEVICE_CLASS, ATTR_ENTITY_ID, EntityCategory
from homeassistant.core import HomeAssistant
from homeassistant.helpers import device_registry as dr, entity_platform, entity_registry as er
from homeassistant.setup import async_setup_component
from tests.opendot_boot.conftest import (
    BOOT_ID,
    FIT,
    KEY,
    SENSOR,
    SYSTEM,
    BootController,
    answer,
    encode,
)


async def test_sensor_state_and_attributes(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    state = hass.states.get(SENSOR)
    assert state is not None
    assert state.state == "committed"
    assert state.attributes[ATTR_DEVICE_CLASS] == SensorDeviceClass.ENUM
    assert state.attributes["options"] == ["committed", "other-slot", "undecided"]
    assert {
        key: state.attributes[key]
        for key in (
            "boot_id",
            "slot",
            "reason",
            "fail_count",
            "boot_seq",
            "current_seq",
            "fit_sha256",
            "system_bytes",
            "system_sha256",
        )
    } == {
        "boot_id": BOOT_ID,
        "slot": "a",
        "reason": "normal",
        "fail_count": 0,
        "boot_seq": 5,
        "current_seq": 5,
        "fit_sha256": FIT,
        "system_bytes": 4096,
        "system_sha256": SYSTEM,
    }
    assert "standing" not in state.attributes


async def test_sensor_attribute_current_seq_may_be_none(
    hass: HomeAssistant, entry: MockConfigEntry, controller: BootController
) -> None:
    controller.reply_with = encode(answer(standing="undecided", current_seq=None))
    assert await async_setup_component(hass, "homeassistant", {})
    await hass.services.async_call(
        "homeassistant", "update_entity", {ATTR_ENTITY_ID: SENSOR}, blocking=True
    )
    state = hass.states.get(SENSOR)
    assert state is not None
    assert state.state == "undecided"
    assert state.attributes["current_seq"] is None


async def test_sensor_registry_entry_and_device(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    registered = er.async_get(hass).async_get(SENSOR)
    assert registered is not None
    assert registered.unique_id == f"{KEY}_boot"
    assert registered.translation_key == "boot"
    assert registered.entity_category is EntityCategory.DIAGNOSTIC
    assert registered.has_entity_name is True
    assert registered.config_entry_id == entry.entry_id
    device = dr.async_get(hass).async_get_device_by_identifier((DOMAIN, KEY), entry.entry_id)
    assert device is not None
    assert device.name == "OpenDot bench"
    assert device.manufacturer == "OpenDot"
    assert registered.device_id == device.id


async def test_update_entity_refreshes_the_sensor(
    hass: HomeAssistant, entry: MockConfigEntry, controller: BootController
) -> None:
    assert await async_setup_component(hass, "homeassistant", {})
    controller.reply_with = encode(answer(standing="other-slot"))
    before = len(controller.asked)
    await hass.services.async_call(
        "homeassistant", "update_entity", {ATTR_ENTITY_ID: SENSOR}, blocking=True
    )
    await hass.async_block_till_done()
    assert len(controller.asked) == before + 1
    state = hass.states.get(SENSOR)
    assert state is not None
    assert state.state == "other-slot"


async def test_update_entity_with_a_failing_controller_makes_the_sensor_unavailable(
    hass: HomeAssistant, entry: MockConfigEntry, controller: BootController
) -> None:
    assert await async_setup_component(hass, "homeassistant", {})
    controller.reply_with = None
    await hass.services.async_call(
        "homeassistant", "update_entity", {ATTR_ENTITY_ID: SENSOR}, blocking=True
    )
    state = hass.states.get(SENSOR)
    assert state is not None
    assert state.state == "unavailable"
    [platform] = entity_platform.async_get_platforms(hass, DOMAIN)
    assert platform.entities[SENSOR].extra_state_attributes == {}


async def test_update_of_a_disabled_entity_does_not_probe(
    hass: HomeAssistant, entry: MockConfigEntry, controller: BootController
) -> None:
    [platform] = entity_platform.async_get_platforms(hass, DOMAIN)
    sensor = platform.entities[SENSOR]
    registry = er.async_get(hass)
    registry.async_update_entity(SENSOR, disabled_by=er.RegistryEntryDisabler.USER)
    await hass.async_block_till_done()
    before = len(controller.asked)
    await sensor.async_update()
    assert len(controller.asked) == before

from typing import Any, override

from homeassistant.components.sensor import SensorDeviceClass, SensorEntity
from homeassistant.const import EntityCategory
from homeassistant.core import Event, HomeAssistant, callback
from homeassistant.helpers import issue_registry as ir
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from . import reports
from .const import DOMAIN
from .coordinator import OtaConfigEntry, device_info

PARALLEL_UPDATES = 0


async def async_setup_entry(
    hass: HomeAssistant, entry: OtaConfigEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    entry.runtime_data.async_add_for_each_device(
        lambda devices: async_add_entities(RequestSensor(device) for device in devices)
    )


class RequestSensor(SensorEntity):
    _attr_has_entity_name = True
    _attr_should_poll = False
    _attr_translation_key = "request"
    _attr_device_class = SensorDeviceClass.ENUM
    _attr_entity_category = EntityCategory.DIAGNOSTIC
    _attr_options = reports.STATES

    def __init__(self, device: str) -> None:
        self._device = device
        self._attr_unique_id = f"{device}_request"
        self._attr_device_info = device_info(device)

    @property
    @override
    def native_value(self) -> str:
        return reports.async_state(self.hass, self._device)

    @override
    async def async_added_to_hass(self) -> None:
        @callback
        def ours(data: ir.EventIssueRegistryUpdatedData) -> bool:
            return data["domain"] == DOMAIN

        @callback
        def changed(_: Event[Any]) -> None:
            self.async_write_ha_state()

        self.async_on_remove(
            self.hass.bus.async_listen(
                ir.EVENT_REPAIRS_ISSUE_REGISTRY_UPDATED, changed, event_filter=ours
            )
        )

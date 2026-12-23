from dataclasses import asdict
from typing import Any, override

from homeassistant.components.sensor import SensorDeviceClass, SensorEntity
from homeassistant.const import CONF_NAME, EntityCategory
from homeassistant.core import HomeAssistant
from homeassistant.helpers.device_registry import DeviceInfo
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback
from homeassistant.helpers.update_coordinator import CoordinatorEntity

from .client import STANDINGS
from .const import CONF_PUBLIC_KEY, DOMAIN
from .coordinator import BootConfigEntry, BootCoordinator, entry_title

PARALLEL_UPDATES = 0


async def async_setup_entry(
    hass: HomeAssistant, entry: BootConfigEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    async_add_entities([BootSensor(entry.runtime_data)])


class BootSensor(CoordinatorEntity[BootCoordinator], SensorEntity):
    _attr_has_entity_name = True
    _attr_translation_key = "boot"
    _attr_device_class = SensorDeviceClass.ENUM
    _attr_entity_category = EntityCategory.DIAGNOSTIC
    _attr_options = STANDINGS

    def __init__(self, coordinator: BootCoordinator) -> None:
        super().__init__(coordinator)
        data = coordinator.config_entry.data
        self._attr_unique_id = f"{data[CONF_PUBLIC_KEY]}_boot"
        self._attr_device_info = DeviceInfo(
            identifiers={(DOMAIN, data[CONF_PUBLIC_KEY])},
            manufacturer="OpenDot",
            name=entry_title(data[CONF_NAME]),
        )

    @property
    @override
    def native_value(self) -> str:
        return self.coordinator.data.standing

    @property
    @override
    def extra_state_attributes(self) -> dict[str, Any]:
        if not self.available:
            return {}
        attributes = asdict(self.coordinator.data)
        del attributes["standing"]
        return attributes

    @override
    async def async_update(self) -> None:
        if self.enabled:
            await self.coordinator.async_refresh()

import logging
from typing import Any

from homeassistant.config_entries import ConfigEntry
from homeassistant.core import HomeAssistant
from homeassistant.helpers.update_coordinator import DataUpdateCoordinator, UpdateFailed

from .client import ControllerClient, Refused, Unavailable
from .const import DOMAIN, IDLE_INTERVAL, JOB_INTERVAL

_LOGGER = logging.getLogger(__name__)

type OtaConfigEntry = ConfigEntry[OtaCoordinator]


class OtaCoordinator(DataUpdateCoordinator[dict[str, dict[str, Any]]]):
    config_entry: OtaConfigEntry

    def __init__(self, hass: HomeAssistant, entry: OtaConfigEntry, client: ControllerClient) -> None:
        super().__init__(
            hass, _LOGGER, config_entry=entry, name=DOMAIN, update_interval=IDLE_INTERVAL
        )
        self.client = client

    async def _async_update_data(self) -> dict[str, dict[str, Any]]:
        try:
            devices = await self.client.devices()
        except (Unavailable, Refused) as err:
            raise UpdateFailed(
                translation_domain=DOMAIN, translation_key="controller_unavailable"
            ) from err
        busy = any(device["job"] for device in devices.values())
        self.update_interval = JOB_INTERVAL if busy else IDLE_INTERVAL
        return devices

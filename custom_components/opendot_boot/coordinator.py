import logging

from homeassistant.config_entries import ConfigEntry
from homeassistant.const import CONF_NAME
from homeassistant.core import HomeAssistant
from homeassistant.helpers.update_coordinator import DataUpdateCoordinator, UpdateFailed

from .client import Observation, ObservationClient, ProbeError
from .const import CONF_PUBLIC_KEY, DOMAIN, POLL_INTERVAL, SOCKET_DIRECTORY

_LOGGER = logging.getLogger(__name__)

type BootConfigEntry = ConfigEntry[BootCoordinator]


def socket_path(hass: HomeAssistant, name: str) -> str:
    return hass.config.path(SOCKET_DIRECTORY, f"{name}.sock")


def entry_title(name: str) -> str:
    return f"OpenDot {name}"


class BootCoordinator(DataUpdateCoordinator[Observation]):
    config_entry: BootConfigEntry

    def __init__(self, hass: HomeAssistant, entry: BootConfigEntry) -> None:
        name = entry.data[CONF_NAME]
        super().__init__(
            hass,
            _LOGGER,
            config_entry=entry,
            name=f"{DOMAIN} {name}",
            update_interval=POLL_INTERVAL,
        )
        self.client = ObservationClient(socket_path(hass, name), entry.data[CONF_PUBLIC_KEY])

    async def _async_update_data(self) -> Observation:
        try:
            return await self.client.observe()
        except ProbeError as err:
            raise UpdateFailed(translation_domain=DOMAIN, translation_key=err.code) from err

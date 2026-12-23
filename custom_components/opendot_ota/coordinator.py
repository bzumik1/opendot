from collections.abc import Callable
import logging
from typing import Any

from homeassistant.config_entries import ConfigEntry
from homeassistant.core import HomeAssistant, callback
from homeassistant.helpers.device_registry import DeviceInfo
from homeassistant.helpers.update_coordinator import DataUpdateCoordinator, UpdateFailed

from . import reports
from .client import ControllerClient, Refused, Unavailable
from .const import DOMAIN, IDLE_INTERVAL, JOB_INTERVAL

_LOGGER = logging.getLogger(__name__)

UBOOT = "/uboot"

type OtaConfigEntry = ConfigEntry[OtaCoordinator]


def device_info(device: str) -> DeviceInfo:
    return DeviceInfo(identifiers={(DOMAIN, device)}, manufacturer="OpenDot", name=device)


def uboot_unique_id(device: str) -> str:
    return f"{device}{UBOOT}"


def reported_as(unique_id: str, operation: str) -> tuple[str, str]:
    if unique_id.endswith(UBOOT):
        return unique_id.removesuffix(UBOOT), f"uboot-{operation}"
    return unique_id, operation


class OtaCoordinator(DataUpdateCoordinator[dict[str, dict[str, Any]]]):
    config_entry: OtaConfigEntry

    def __init__(self, hass: HomeAssistant, entry: OtaConfigEntry, client: ControllerClient) -> None:
        super().__init__(
            hass, _LOGGER, config_entry=entry, name=DOMAIN, update_interval=IDLE_INTERVAL
        )
        self.client = client

    @callback
    def async_add_for_each_device(
        self,
        add: Callable[[list[str]], None],
        wanted: Callable[[dict[str, Any]], bool] = lambda _: True,
    ) -> None:
        known: set[str] = set()

        @callback
        def add_new() -> None:
            have = {name for name, device in self.data.items() if wanted(device)}
            if new := sorted(have - known):
                known.update(new)
                add(new)

        add_new()
        self.config_entry.async_on_unload(self.async_add_listener(add_new))

    async def _async_update_data(self) -> dict[str, dict[str, Any]]:
        try:
            devices = await self.client.devices()
        except (Unavailable, Refused) as err:
            raise UpdateFailed(
                translation_domain=DOMAIN, translation_key="controller_unavailable"
            ) from err
        await reports.async_resolve(self.hass, self.client)
        busy = any(
            device["job"] or (device.get("uboot") or {}).get("job") for device in devices.values()
        )
        self.update_interval = JOB_INTERVAL if busy else IDLE_INTERVAL
        return devices

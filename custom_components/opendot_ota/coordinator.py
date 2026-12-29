from collections.abc import Callable
from functools import partial
import logging

from homeassistant.config_entries import ConfigEntry, ConfigEntryState
from homeassistant.core import HomeAssistant, callback
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers.device_registry import DeviceInfo
from homeassistant.helpers.translation import async_get_translations
from homeassistant.helpers.update_coordinator import DataUpdateCoordinator, UpdateFailed

from . import reports
from .client import ControllerClient, DeviceStatus, Refused, Unavailable, Unreadable
from .const import DOMAIN, IDLE_INTERVAL, JOB_INTERVAL, SILENCE_NOTICE

_LOGGER = logging.getLogger(__name__)

UBOOT = "/uboot"
MESSAGES = f"component.{DOMAIN}.entity.update.release_notes_messages."

type OtaConfigEntry = ConfigEntry[OtaCoordinator]


def device_info(device: str) -> DeviceInfo:
    return DeviceInfo(identifiers={(DOMAIN, device)}, manufacturer="OpenDot", name=device)


def uboot_unique_id(device: str) -> str:
    return f"{device}{UBOOT}"


def reported_as(unique_id: str, operation: str) -> tuple[str, str]:
    if unique_id.endswith(UBOOT):
        return unique_id.removesuffix(UBOOT), f"uboot-{operation}"
    return unique_id, operation


class OtaCoordinator(DataUpdateCoordinator[dict[str, DeviceStatus]]):
    config_entry: OtaConfigEntry

    def __init__(
        self, hass: HomeAssistant, entry: OtaConfigEntry, client: ControllerClient
    ) -> None:
        super().__init__(
            hass, _LOGGER, config_entry=entry, name=DOMAIN, update_interval=IDLE_INTERVAL
        )
        self.client = client
        self.data = {}
        self.messages: dict[str, str] = {}
        self._silent_since: float | None = None
        entry.async_on_unload(partial(reports.async_clear_silent, hass))

    @callback
    def async_add_for_each_device(
        self,
        add: Callable[[list[str]], None],
        wanted: Callable[[DeviceStatus], bool] = lambda _: True,
    ) -> None:
        known: set[str] = set()

        @callback
        def add_new() -> None:
            have = {name for name, device in self.data.items() if wanted(device)}
            known.intersection_update(self.data)
            if new := sorted(have - known):
                known.update(new)
                add(new)

        add_new()
        self.config_entry.async_on_unload(self.async_add_listener(add_new))

    async def _async_load_messages(self) -> None:
        texts = await async_get_translations(
            self.hass, self.hass.config.language, "entity", {DOMAIN}
        )
        self.messages = {
            key.removeprefix(MESSAGES): text
            for key, text in texts.items()
            if key.startswith(MESSAGES)
        }

    @callback
    def _async_remove_gone(self, devices: dict[str, DeviceStatus]) -> None:
        registry = dr.async_get(self.hass)
        listed = {(DOMAIN, device) for device in devices}
        for entry in dr.async_entries_for_config_entry(registry, self.config_entry.entry_id):
            if entry.identifiers.isdisjoint(listed):
                registry.async_remove_device(entry.id)

    @property
    def _is_current(self) -> bool:
        return getattr(self.config_entry, "runtime_data", None) is self

    @callback
    def _async_note_silence(self) -> None:
        now = self.hass.loop.time()
        if self._silent_since is None:
            self._silent_since = now
        if (
            now - self._silent_since >= SILENCE_NOTICE
            and self._is_current
            and not self.config_entry.pref_disable_polling
            and self.config_entry.state is ConfigEntryState.LOADED
        ):
            reports.async_report_silent(self.hass, self.config_entry.entry_id)

    async def _async_ask(self) -> dict[str, DeviceStatus]:
        try:
            return await self.client.devices()
        except Refused as err:
            raise UpdateFailed(
                translation_domain=DOMAIN,
                translation_key="controller_refused",
                translation_placeholders={"code": err.code},
            ) from err
        except Unreadable as err:
            raise UpdateFailed(
                translation_domain=DOMAIN, translation_key="controller_unreadable"
            ) from err
        except Unavailable as err:
            raise UpdateFailed(
                translation_domain=DOMAIN, translation_key="controller_unavailable"
            ) from err

    async def _async_update_data(self) -> dict[str, DeviceStatus]:
        try:
            devices = await self._async_ask()
        except UpdateFailed:
            self._async_note_silence()
            raise
        self._silent_since = None
        if self._is_current:
            reports.async_clear_silent(self.hass)
        await reports.async_resolve(self.hass, self.client)
        await self._async_load_messages()
        self._async_remove_gone(devices)
        busy = any(
            device["job"] or (device["uboot"] and device["uboot"]["job"])
            for device in devices.values()
        )
        self.update_interval = JOB_INTERVAL if busy else IDLE_INTERVAL
        return devices

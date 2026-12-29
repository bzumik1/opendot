from homeassistant.const import Platform
from homeassistant.core import HomeAssistant
from homeassistant.helpers import config_validation as cv
from homeassistant.helpers.typing import ConfigType

from . import reports
from .client import ControllerClient
from .const import DOMAIN, SOCKET
from .coordinator import OtaConfigEntry, OtaCoordinator
from .services import async_setup_services

CONFIG_SCHEMA = cv.config_entry_only_config_schema(DOMAIN)
PLATFORMS = [Platform.SENSOR, Platform.UPDATE]


async def async_setup(hass: HomeAssistant, config: ConfigType) -> bool:
    async_setup_services(hass)
    return True


async def async_setup_entry(hass: HomeAssistant, entry: OtaConfigEntry) -> bool:
    reports.async_make_closable(hass)
    client = ControllerClient(hass.config.path(*SOCKET))
    entry.runtime_data = OtaCoordinator(hass, entry, client)
    if entry.pref_disable_polling:
        await entry.runtime_data.async_config_entry_first_refresh()
    else:
        await entry.runtime_data.async_refresh()
    unedited = entry.modified_at
    await hass.config_entries.async_forward_entry_setups(entry, PLATFORMS)
    if not entry.pref_disable_polling and entry.modified_at != unedited:
        await entry.runtime_data.async_refresh()
    if entry.pref_disable_polling and not entry.runtime_data.last_update_success:
        hass.config_entries.async_schedule_reload(entry.entry_id)
    return True


async def async_unload_entry(hass: HomeAssistant, entry: OtaConfigEntry) -> bool:
    return await hass.config_entries.async_unload_platforms(entry, PLATFORMS)

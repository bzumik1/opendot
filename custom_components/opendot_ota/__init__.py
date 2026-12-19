import probatio

from homeassistant.components.update import DOMAIN as UPDATE_DOMAIN
from homeassistant.const import Platform
from homeassistant.core import HomeAssistant
from homeassistant.helpers import config_validation as cv, service
from homeassistant.helpers.typing import ConfigType

from .client import ControllerClient
from .const import DOMAIN, SOCKET
from .coordinator import OtaConfigEntry, OtaCoordinator

CONFIG_SCHEMA = cv.config_entry_only_config_schema(DOMAIN)

SERVICES = {
    "rollback": None,
    "allow_retry": {probatio.Required("version"): cv.string},
    "abandon": None,
}


async def async_setup(hass: HomeAssistant, config: ConfigType) -> bool:
    for name, schema in SERVICES.items():
        service.async_register_platform_entity_service(
            hass,
            DOMAIN,
            name,
            admin_only=True,
            entity_domain=UPDATE_DOMAIN,
            func=f"async_{name}",
            schema=schema,
        )
    return True


async def async_setup_entry(hass: HomeAssistant, entry: OtaConfigEntry) -> bool:
    client = ControllerClient(hass.config.path(*SOCKET))
    entry.runtime_data = OtaCoordinator(hass, entry, client)
    await entry.runtime_data.async_config_entry_first_refresh()
    await hass.config_entries.async_forward_entry_setups(entry, [Platform.UPDATE])
    return True


async def async_unload_entry(hass: HomeAssistant, entry: OtaConfigEntry) -> bool:
    return await hass.config_entries.async_unload_platforms(entry, [Platform.UPDATE])

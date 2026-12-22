from dataclasses import asdict
from typing import Any

from homeassistant.components.diagnostics import async_redact_data
from homeassistant.config_entries import ConfigEntryState
from homeassistant.const import CONF_NAME
from homeassistant.core import HomeAssistant

from .const import CONF_PUBLIC_KEY
from .coordinator import BootConfigEntry

TO_REDACT = {CONF_NAME, CONF_PUBLIC_KEY, "boot_id", "title", "unique_id"}


async def async_get_config_entry_diagnostics(
    hass: HomeAssistant, entry: BootConfigEntry
) -> dict[str, Any]:
    found: dict[str, Any] = {
        "entry": {
            "state": entry.state.value,
            "version": entry.version,
            "title": entry.title,
            "unique_id": entry.unique_id,
            "data": dict(entry.data),
        }
    }
    if entry.state is ConfigEntryState.LOADED:
        coordinator = entry.runtime_data
        interval = coordinator.update_interval
        found["controller"] = {
            "last_update_success": coordinator.last_update_success,
            "update_interval": interval and interval.total_seconds(),
        }
        found["observation"] = asdict(coordinator.data)
    return async_redact_data(found, TO_REDACT)

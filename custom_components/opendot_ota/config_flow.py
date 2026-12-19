from typing import Any

from homeassistant.config_entries import ConfigFlow, ConfigFlowResult

from .client import ControllerClient, Refused, Unavailable
from .const import DOMAIN, SOCKET


class OtaConfigFlow(ConfigFlow, domain=DOMAIN):
    async def async_step_user(self, user_input: dict[str, Any] | None = None) -> ConfigFlowResult:
        errors = {}
        if user_input is not None:
            try:
                await ControllerClient(self.hass.config.path(*SOCKET)).devices()
            except (Unavailable, Refused):
                errors["base"] = "cannot_connect"
            else:
                return self.async_create_entry(title="OpenDot OTA", data={})
        return self.async_show_form(step_id="user", errors=errors)

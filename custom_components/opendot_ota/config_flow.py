from typing import Any

from homeassistant.config_entries import ConfigFlow, ConfigFlowResult

from .client import ControllerClient, Refused, Unavailable, Unreadable
from .const import DOMAIN, SOCKET


class OtaConfigFlow(ConfigFlow, domain=DOMAIN):
    async def _async_check(self) -> dict[str, str]:
        try:
            await ControllerClient(self.hass.config.path(*SOCKET)).devices()
        except Refused:
            return {"base": "refused"}
        except Unreadable:
            return {"base": "invalid_answer"}
        except Unavailable:
            return {"base": "cannot_connect"}
        return {}

    async def async_step_user(self, user_input: dict[str, Any] | None = None) -> ConfigFlowResult:
        errors: dict[str, str] = {}
        if user_input is not None and not (errors := await self._async_check()):
            return self.async_create_entry(title="OpenDot OTA", data={})
        return self.async_show_form(step_id="user", errors=errors)

    async def async_step_reconfigure(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        errors: dict[str, str] = {}
        if user_input is not None and not (errors := await self._async_check()):
            return self.async_update_reload_and_abort(self._get_reconfigure_entry())
        return self.async_show_form(step_id="reconfigure", errors=errors)

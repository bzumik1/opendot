import re
from typing import Any

import probatio

from homeassistant.config_entries import ConfigFlow, ConfigFlowResult
from homeassistant.const import CONF_NAME

from .client import ObservationClient, ProbeError
from .const import CONF_PUBLIC_KEY, DOMAIN
from .coordinator import socket_path

NAME = re.compile(r"[a-z][a-z0-9_]{0,31}")
PUBLIC_KEY = re.compile(r"[0-9a-f]{64}")
SCHEMA = probatio.Schema(
    {probatio.Required(CONF_NAME): str, probatio.Required(CONF_PUBLIC_KEY): str}
)


class BootConfigFlow(ConfigFlow, domain=DOMAIN):
    def _name_used(self, name: str) -> bool:
        return any(entry.data.get(CONF_NAME) == name for entry in self._async_current_entries())

    async def async_step_user(self, user_input: dict[str, Any] | None = None) -> ConfigFlowResult:
        errors: dict[str, str] = {}
        if user_input is not None:
            name = user_input[CONF_NAME]
            public_key = user_input[CONF_PUBLIC_KEY]
            if not NAME.fullmatch(name):
                errors[CONF_NAME] = "invalid_name"
            if not PUBLIC_KEY.fullmatch(public_key):
                errors[CONF_PUBLIC_KEY] = "invalid_public_key"
            if not errors:
                await self.async_set_unique_id(public_key)
                self._abort_if_unique_id_configured()
                if self._name_used(name):
                    errors[CONF_NAME] = "name_exists"
            if not errors:
                try:
                    await ObservationClient(socket_path(self.hass, name), public_key).observe()
                except ProbeError as err:
                    errors["base"] = err.code
                else:
                    self._abort_if_unique_id_configured()
                    if self._name_used(name):
                        errors[CONF_NAME] = "name_exists"
            if not errors:
                return self.async_create_entry(
                    title=f"OpenDot {name}", data={CONF_NAME: name, CONF_PUBLIC_KEY: public_key}
                )
        return self.async_show_form(
            step_id="user",
            data_schema=self.add_suggested_values_to_schema(SCHEMA, user_input),
            errors=errors,
        )

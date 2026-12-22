import re
from typing import Any

import probatio

from homeassistant.config_entries import ConfigEntry, ConfigFlow, ConfigFlowResult
from homeassistant.const import CONF_NAME

from .client import ObservationClient, ProbeError
from .const import CONF_PUBLIC_KEY, DOMAIN
from .coordinator import entry_title, socket_path

NAME = re.compile(r"[a-z][a-z0-9_]{0,31}")
PUBLIC_KEY = re.compile(r"[0-9a-f]{64}")
SCHEMA = probatio.Schema(
    {probatio.Required(CONF_NAME): str, probatio.Required(CONF_PUBLIC_KEY): str}
)
NAME_SCHEMA = probatio.Schema({probatio.Required(CONF_NAME): str})


class BootConfigFlow(ConfigFlow, domain=DOMAIN):
    def _check_name(self, name: str, own: ConfigEntry | None = None) -> dict[str, str]:
        if not NAME.fullmatch(name):
            return {CONF_NAME: "invalid_name"}
        if any(
            entry.data.get(CONF_NAME) == name
            for entry in self._async_current_entries()
            if own is None or entry.entry_id != own.entry_id
        ):
            return {CONF_NAME: "name_exists"}
        return {}

    async def _async_probe(self, name: str, public_key: str) -> dict[str, str]:
        try:
            await ObservationClient(socket_path(self.hass, name), public_key).observe()
        except ProbeError as err:
            return {"base": err.code}
        return {}

    async def async_step_user(self, user_input: dict[str, Any] | None = None) -> ConfigFlowResult:
        errors: dict[str, str] = {}
        if user_input is not None:
            name = user_input[CONF_NAME]
            public_key = user_input[CONF_PUBLIC_KEY]
            if PUBLIC_KEY.fullmatch(public_key):
                await self.async_set_unique_id(public_key)
                self._abort_if_unique_id_configured()
            else:
                errors[CONF_PUBLIC_KEY] = "invalid_public_key"
            errors |= self._check_name(name)
            if not errors and not (errors := await self._async_probe(name, public_key)):
                self._abort_if_unique_id_configured()
                errors = self._check_name(name)
            if not errors:
                return self.async_create_entry(
                    title=entry_title(name), data={CONF_NAME: name, CONF_PUBLIC_KEY: public_key}
                )
        return self.async_show_form(
            step_id="user",
            data_schema=self.add_suggested_values_to_schema(SCHEMA, user_input),
            errors=errors,
        )

    async def async_step_reconfigure(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        entry = self._get_reconfigure_entry()
        errors: dict[str, str] = {}
        if user_input is not None:
            name = user_input[CONF_NAME]
            errors = self._check_name(name, entry)
            if not errors and not (
                errors := await self._async_probe(name, entry.data[CONF_PUBLIC_KEY])
            ):
                errors = self._check_name(name, entry)
            if not errors:
                named = entry.title == entry_title(entry.data[CONF_NAME])
                return self.async_update_reload_and_abort(
                    entry,
                    title=entry_title(name) if named else entry.title,
                    data_updates={CONF_NAME: name},
                )
        return self.async_show_form(
            step_id="reconfigure",
            data_schema=self.add_suggested_values_to_schema(NAME_SCHEMA, user_input or entry.data),
            errors=errors,
        )

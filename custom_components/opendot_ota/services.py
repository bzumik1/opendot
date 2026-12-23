from collections.abc import Mapping
from functools import partial
from typing import Any

import probatio

from homeassistant.components.update import DOMAIN as UPDATE_DOMAIN
from homeassistant.components.update.const import DATA_COMPONENT
from homeassistant.const import (
    ATTR_DOMAIN,
    ATTR_ENTITY_ID,
    ATTR_SERVICE,
    ATTR_SERVICE_DATA,
    ENTITY_MATCH_ALL,
    EVENT_CALL_SERVICE,
)
from homeassistant.core import Context, Event, HomeAssistant, ServiceCall, callback
from homeassistant.exceptions import HomeAssistantError, ServiceValidationError
from homeassistant.helpers import (
    config_validation as cv,
    entity_registry as er,
    service,
    target,
)
from homeassistant.helpers.chat_session import current_session
from homeassistant.helpers.script import script_stack_cv

from . import reports
from .const import DOMAIN
from .coordinator import reported_as

DIRECT_ACTION = "websocket_api."
SERVICES = {
    "rollback": None,
    "allow_retry": {probatio.Required("version"): cv.string},
    "abandon": None,
}
TARGET_SCHEMA = cv.make_entity_service_schema(None, extra=probatio.ALLOW_EXTRA)


@callback
def is_direct_operator(context: Context | None) -> bool:
    return (
        context is not None
        and context.user_id is not None
        and current_session.get() is None
        and all(run.startswith(DIRECT_ACTION) for run in script_stack_cv.get() or ())
    )


@callback
def _unavailable_targets(hass: HomeAssistant, data: Mapping[str, Any]) -> list[er.RegistryEntry]:
    ours = {
        entry.entity_id: entry
        for entry in er.async_get(hass).entities.values()
        if entry.platform == DOMAIN and entry.domain == UPDATE_DOMAIN and not entry.disabled
    }
    selection = target.TargetSelection(data)
    if data.get(ATTR_ENTITY_ID) == ENTITY_MATCH_ALL:
        wanted = set(ours) - target.async_extract_excluded_entity_ids(hass, selection)
    else:
        selected = target.async_extract_referenced_entity_ids(hass, selection)
        wanted = selected.referenced | selected.indirectly_referenced
    component = hass.data[DATA_COMPONENT]
    return [
        entry
        for entity_id, entry in ours.items()
        if entity_id in wanted
        and ((entity := component.get_entity(entity_id)) is None or not entity.available)
    ]


@callback
def _is_install(data: Mapping[str, Any]) -> bool:
    return data[ATTR_DOMAIN] == UPDATE_DOMAIN and data[ATTR_SERVICE] == "install"


async def _async_report_skipped_install(hass: HomeAssistant, event: Event) -> None:
    try:
        data = TARGET_SCHEMA(event.data[ATTR_SERVICE_DATA])
    except probatio.Invalid:
        return
    skipped = _unavailable_targets(hass, data)
    if not skipped or not is_direct_operator(event.context):
        return
    user = await hass.auth.async_get_user(event.context.user_id)
    if user is None or not user.is_admin:
        return
    for entry in skipped:
        reports.async_report_not_sent(
            hass,
            entry.config_entry_id,
            *reported_as(entry.unique_id, "install"),
            data.get("version"),
        )


async def _async_handle(hass: HomeAssistant, call: ServiceCall) -> None:
    if not is_direct_operator(call.context):
        raise ServiceValidationError(translation_domain=DOMAIN, translation_key="operator_only")
    if skipped := _unavailable_targets(hass, call.data):
        for entry in skipped:
            reports.async_report_not_sent(
                hass,
                entry.config_entry_id,
                *reported_as(entry.unique_id, call.service),
                call.data.get("version"),
            )
        raise HomeAssistantError(
            translation_domain=DOMAIN, translation_key=reports.NOT_SENT
        )
    entities = {
        entity.entity_id: entity
        for entity in hass.data[DATA_COMPONENT].entities
        if entity.platform.platform_name == DOMAIN
    }
    await service.entity_service_call(
        hass, entities, f"async_{call.service}", call, admin_only=True
    )


@callback
def async_setup_services(hass: HomeAssistant) -> None:
    for name, schema in SERVICES.items():
        service.async_register_admin_service(
            hass,
            DOMAIN,
            name,
            partial(_async_handle, hass),
            schema=cv.make_entity_service_schema(schema),
        )
    hass.bus.async_listen(
        EVENT_CALL_SERVICE,
        partial(_async_report_skipped_install, hass),
        event_filter=_is_install,
    )

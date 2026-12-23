from collections.abc import Mapping
from functools import partial
import logging
from typing import Any

import probatio

from homeassistant.components.update import DOMAIN as UPDATE_DOMAIN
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
    entity_platform,
    entity_registry as er,
    service,
    target,
)
from homeassistant.helpers.chat_session import current_session
from homeassistant.helpers.entity import Entity
from homeassistant.helpers.script import script_stack_cv
from homeassistant.helpers.typing import VolDictType

from . import reports
from .const import DOMAIN
from .coordinator import reported_as

_LOGGER = logging.getLogger(__name__)

DIRECT_ACTION = "websocket_api."
SERVICES: dict[str, VolDictType | None] = {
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
def _registered(hass: HomeAssistant) -> dict[str, er.RegistryEntry]:
    return {
        entry.entity_id: entry
        for entry in er.async_get(hass).entities.values()
        if entry.platform == DOMAIN and entry.domain == UPDATE_DOMAIN and not entry.disabled
    }


@callback
def _loaded(hass: HomeAssistant) -> dict[str, Entity]:
    return {
        entity_id: entity
        for platform in entity_platform.async_get_platforms(hass, DOMAIN)
        if platform.domain == UPDATE_DOMAIN
        for entity_id, entity in platform.entities.items()
    }


@callback
def _targets(
    hass: HomeAssistant, ours: Mapping[str, er.RegistryEntry], data: Mapping[str, Any]
) -> tuple[list[er.RegistryEntry], set[str]]:
    selection = target.TargetSelection(dict(data))
    if data.get(ATTR_ENTITY_ID) == ENTITY_MATCH_ALL:
        named: set[str] = set()
        wanted = set(ours) - target.async_extract_excluded_entity_ids(hass, selection)
    else:
        selected = target.async_extract_referenced_entity_ids(hass, selection)
        named = selected.referenced
        wanted = named | selected.indirectly_referenced
    chosen = [entry for entity_id, entry in ours.items() if entity_id in wanted]
    return chosen, named - ours.keys()


@callback
def _unavailable(hass: HomeAssistant, chosen: list[er.RegistryEntry]) -> list[er.RegistryEntry]:
    loaded = _loaded(hass)
    return [
        entry
        for entry in chosen
        if (entity := loaded.get(entry.entity_id)) is None or not entity.available
    ]


@callback
def _is_install(data: Mapping[str, Any]) -> bool:
    return bool(data.get(ATTR_DOMAIN) == UPDATE_DOMAIN and data.get(ATTR_SERVICE) == "install")


async def _async_report_skipped_install(hass: HomeAssistant, event: Event) -> None:
    try:
        data = TARGET_SCHEMA(event.data.get(ATTR_SERVICE_DATA))
    except probatio.Invalid:
        _LOGGER.debug("Ignoring an install event without a valid target")
        return
    chosen, _ = _targets(hass, _registered(hass), data)
    skipped = _unavailable(hass, chosen)
    user_id = event.context.user_id
    if not skipped or user_id is None or not is_direct_operator(event.context):
        return
    user = await hass.auth.async_get_user(user_id)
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
    chosen, strangers = _targets(hass, _registered(hass), call.data)
    if strangers or not chosen:
        raise ServiceValidationError(translation_domain=DOMAIN, translation_key="unknown_target")
    if skipped := _unavailable(hass, chosen):
        for entry in skipped:
            reports.async_report_not_sent(
                hass,
                entry.config_entry_id,
                *reported_as(entry.unique_id, call.service),
                call.data.get("version"),
            )
        raise HomeAssistantError(translation_domain=DOMAIN, translation_key=reports.NOT_SENT)
    await service.entity_service_call(
        hass, _loaded(hass), f"async_{call.service}", call, admin_only=True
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

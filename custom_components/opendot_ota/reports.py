from typing import Any
from uuid import uuid4

from homeassistant.core import HomeAssistant, callback
from homeassistant.helpers import issue_registry as ir

from .client import ControllerClient, Refused, Unavailable
from .const import DOMAIN

OK = "ok"
NOT_SENT = "request_not_sent"
OUTCOME_UNKNOWN = "outcome_unknown"
CONTROLLER_SILENT = "controller_silent"
STATES = [OK, NOT_SENT, OUTCOME_UNKNOWN]


@callback
def _issues(hass: HomeAssistant, key: str) -> list[tuple[ir.IssueEntry, dict[str, Any]]]:
    return [
        (issue, issue.data)
        for issue in ir.async_get(hass).issues.values()
        if issue.domain == DOMAIN and issue.translation_key == key and issue.data
    ]


@callback
def _create(
    hass: HomeAssistant,
    entry_id: str | None,
    key: str,
    name: str,
    device: str,
    label: str,
    request: str | None = None,
) -> None:
    linked = entry_id if entry_id and hass.config_entries.async_get_entry(entry_id) else None
    ir.async_create_issue(
        hass,
        DOMAIN,
        f"{key}_{name}",
        config_entry_id=linked,
        data={"device": device, "label": label, "request": request, "report": uuid4().hex},
        is_fixable=key in (NOT_SENT, OUTCOME_UNKNOWN),
        is_persistent=True,
        severity=ir.IssueSeverity.WARNING,
        translation_key=key,
        translation_placeholders={"device": device, "request": label},
    )


@callback
def async_report_not_sent(
    hass: HomeAssistant,
    entry_id: str | None,
    device: str,
    operation: str,
    version: str | None,
    request: str | None = None,
) -> None:
    if request is not None:
        ir.async_delete_issue(hass, DOMAIN, f"{OUTCOME_UNKNOWN}_{request}")
    label = f"{operation} {version}" if version else operation
    _create(hass, entry_id, NOT_SENT, device, device, label)


@callback
def async_report_unknown(
    hass: HomeAssistant, entry_id: str, device: str, operation: str, version: str, request: str
) -> None:
    _create(hass, entry_id, OUTCOME_UNKNOWN, request, device, f"{operation} {version}", request)


@callback
def async_report_silent(hass: HomeAssistant, entry_id: str) -> None:
    ir.async_create_issue(
        hass,
        DOMAIN,
        CONTROLLER_SILENT,
        config_entry_id=entry_id,
        is_fixable=False,
        severity=ir.IssueSeverity.WARNING,
        translation_key=CONTROLLER_SILENT,
    )


@callback
def async_clear_silent(hass: HomeAssistant) -> None:
    ir.async_delete_issue(hass, DOMAIN, CONTROLLER_SILENT)


@callback
def async_not_sent(hass: HomeAssistant, device: str) -> dict[str, Any] | None:
    issue = ir.async_get(hass).async_get_issue(DOMAIN, f"{NOT_SENT}_{device}")
    return issue.data if issue else None


@callback
def async_answered(
    hass: HomeAssistant, device: str, request: str, earlier: dict[str, Any] | None
) -> None:
    if async_not_sent(hass, device) == earlier:
        ir.async_delete_issue(hass, DOMAIN, f"{NOT_SENT}_{device}")
    ir.async_delete_issue(hass, DOMAIN, f"{OUTCOME_UNKNOWN}_{request}")


@callback
def async_make_closable(hass: HomeAssistant) -> None:
    for issue, data in _issues(hass, OUTCOME_UNKNOWN):
        if not issue.is_fixable:
            ir.async_create_issue(
                hass,
                DOMAIN,
                issue.issue_id,
                breaks_in_ha_version=issue.breaks_in_ha_version,
                config_entry_id=issue.config_entry_id,
                config_subentry_id=issue.config_subentry_id,
                data=data,
                is_fixable=True,
                is_persistent=issue.is_persistent,
                issue_domain=issue.issue_domain,
                learn_more_url=issue.learn_more_url,
                severity=issue.severity or ir.IssueSeverity.WARNING,
                translation_key=OUTCOME_UNKNOWN,
                translation_placeholders=issue.translation_placeholders,
            )


@callback
def async_state(hass: HomeAssistant, device: str) -> str:
    for key in (OUTCOME_UNKNOWN, NOT_SENT):
        if any(data["device"] == device for _, data in _issues(hass, key)):
            return key
    return OK


@callback
def async_count(hass: HomeAssistant) -> dict[str, int]:
    return {key: len(_issues(hass, key)) for key in (NOT_SENT, OUTCOME_UNKNOWN)}


async def async_resolve(hass: HomeAssistant, client: ControllerClient) -> None:
    for issue, data in _issues(hass, OUTCOME_UNKNOWN):
        try:
            known = await client.knows(data["request"])
        except (Unavailable, Refused):
            return
        if known:
            ir.async_delete_issue(hass, DOMAIN, issue.issue_id)

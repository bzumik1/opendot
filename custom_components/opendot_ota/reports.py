from datetime import timedelta

from homeassistant.core import HomeAssistant, callback
from homeassistant.helpers import issue_registry as ir
from homeassistant.util import dt as dt_util

from .client import ControllerClient, Refused, Unavailable
from .const import DOMAIN, SETTLE_TIME

OK = "ok"
NOT_SENT = "request_not_sent"
OUTCOME_UNKNOWN = "outcome_unknown"
STATES = [OK, NOT_SENT, OUTCOME_UNKNOWN]


@callback
def _issues(hass: HomeAssistant, key: str) -> list[ir.IssueEntry]:
    return [
        issue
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
    ir.async_create_issue(
        hass,
        DOMAIN,
        f"{key}_{name}",
        config_entry_id=entry_id,
        data={"device": device, "label": label, "request": request},
        is_fixable=key == NOT_SENT,
        is_persistent=True,
        severity=ir.IssueSeverity.WARNING,
        translation_key=key,
        translation_placeholders={"device": device, "request": label},
    )


@callback
def async_report_not_sent(
    hass: HomeAssistant, entry_id: str | None, device: str, operation: str, version: str | None
) -> None:
    label = f"{operation} {version}" if version else operation
    _create(hass, entry_id, NOT_SENT, device, device, label)


@callback
def async_report_unknown(
    hass: HomeAssistant, entry_id: str, device: str, operation: str, version: str, request: str
) -> None:
    _create(
        hass, entry_id, OUTCOME_UNKNOWN, request, device, f"{operation} {version}", request
    )


@callback
def async_answered(hass: HomeAssistant, device: str) -> None:
    ir.async_delete_issue(hass, DOMAIN, f"{NOT_SENT}_{device}")


@callback
def async_state(hass: HomeAssistant, device: str) -> str:
    for key in (OUTCOME_UNKNOWN, NOT_SENT):
        if any(issue.data["device"] == device for issue in _issues(hass, key)):
            return key
    return OK


async def async_resolve(hass: HomeAssistant, client: ControllerClient) -> None:
    for issue in _issues(hass, OUTCOME_UNKNOWN):
        try:
            known = await client.knows(issue.data["request"])
        except (Unavailable, Refused):
            return
        if not known:
            if dt_util.utcnow() - issue.created < timedelta(seconds=SETTLE_TIME):
                continue
            device = issue.data["device"]
            _create(
                hass, issue.config_entry_id, NOT_SENT, device, device, issue.data["label"]
            )
        ir.async_delete_issue(hass, DOMAIN, issue.issue_id)

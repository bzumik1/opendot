from typing import Any

from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota.const import DOMAIN
from homeassistant.core import Context, HomeAssistant
from homeassistant.helpers import issue_registry as ir


async def refresh(entry: MockConfigEntry) -> None:
    await entry.runtime_data.async_refresh()


async def call(
    hass: HomeAssistant,
    service: str,
    data: dict[str, Any],
    user_id: str | None,
    domain: str = DOMAIN,
) -> None:
    await hass.services.async_call(
        domain, service, data, context=Context(user_id=user_id), blocking=True
    )


def issues(hass: HomeAssistant, key: str | None = None) -> dict[str, ir.IssueEntry]:
    return {
        issue_id: issue
        for (domain, issue_id), issue in ir.async_get(hass).issues.items()
        if domain == DOMAIN and (key is None or issue.translation_key == key)
    }

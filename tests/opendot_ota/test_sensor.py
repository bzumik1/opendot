from typing import Any
from unittest.mock import patch

import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota import reports
from homeassistant.auth.models import User
from homeassistant.core import Event, HomeAssistant, callback
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import entity_registry as er, issue_registry as ir
from homeassistant.helpers.event import (
    async_track_state_change_event,
    async_track_state_report_event,
)
from tests.opendot_ota.conftest import Controller
from tests.opendot_ota.support import call, issues

SENSOR = "sensor.one_last_request"


def state_of(hass: HomeAssistant, entity: str = SENSOR) -> str:
    state = hass.states.get(entity)
    assert state is not None
    return state.state


async def test_the_sensor_starts_ok_and_describes_itself(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    state = hass.states.get(SENSOR)
    assert state is not None
    assert state.state == "ok"
    assert state.attributes["options"] == ["ok", "request_not_sent", "outcome_unknown"]
    assert state.attributes["device_class"] == "enum"
    registered = er.async_get(hass).async_get(SENSOR)
    assert registered is not None
    assert registered.unique_id == "one_request"
    assert registered.entity_category is er.EntityCategory.DIAGNOSTIC
    assert hass.states.get("sensor.two_last_request") is not None


async def test_the_sensor_follows_the_issue_registry(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    await hass.async_block_till_done()
    assert state_of(hass) == "request_not_sent"
    assert state_of(hass, "sensor.two_last_request") == "ok"
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.0", "r1")
    await hass.async_block_till_done()
    assert state_of(hass) == "outcome_unknown"
    ir.async_delete_issue(hass, "opendot_ota", "outcome_unknown_r1")
    await hass.async_block_till_done()
    assert state_of(hass) == "request_not_sent"
    reports.async_answered(hass, "one", "r1", reports.async_not_sent(hass, "one"))
    await hass.async_block_till_done()
    assert state_of(hass) == "ok"


async def test_the_sensor_shows_a_request_that_could_not_be_sent(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    await controller.stop()
    with (
        patch("custom_components.opendot_ota.client.SEND_PAUSE", 0),
        pytest.raises(HomeAssistantError),
    ):
        await call(
            hass, "install", {"entity_id": "update.one"}, hass_admin_user.id, domain="update"
        )
    await hass.async_block_till_done()
    assert state_of(hass) == "request_not_sent"
    assert state_of(hass, "sensor.two_last_request") == "ok"


async def test_the_sensor_shows_a_request_with_an_unknown_outcome(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    controller.raw["install"] = None
    with (
        patch("custom_components.opendot_ota.client.SEND_PAUSE", 0),
        pytest.raises(HomeAssistantError),
    ):
        await call(
            hass, "install", {"entity_id": "update.one"}, hass_admin_user.id, domain="update"
        )
    await hass.async_block_till_done()
    assert state_of(hass) == "outcome_unknown"
    assert len(issues(hass, "outcome_unknown")) == 1


def count_writes(hass: HomeAssistant) -> list[str]:
    writes: list[str] = []

    @callback
    def seen(event: Event[Any]) -> None:
        writes.append(event.data["entity_id"])

    async_track_state_report_event(
        hass, ["sensor.one_last_request", "sensor.two_last_request"], seen
    )
    async_track_state_change_event(
        hass, ["sensor.one_last_request", "sensor.two_last_request"], seen
    )
    return writes


async def test_an_issue_of_another_domain_does_not_write_the_state(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    writes = count_writes(hass)
    ir.async_create_issue(
        hass,
        "other",
        "problem",
        is_fixable=False,
        severity=ir.IssueSeverity.WARNING,
        translation_key="problem",
    )
    await hass.async_block_till_done()
    assert writes == []


async def test_an_issue_of_our_domain_writes_the_state(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    writes = count_writes(hass)
    reports.async_report_not_sent(hass, entry.entry_id, "two", "install", "1.0")
    await hass.async_block_till_done()
    assert sorted(writes) == ["sensor.one_last_request", "sensor.two_last_request"]

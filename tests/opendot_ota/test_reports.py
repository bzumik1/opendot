from typing import Any

import pytest
from pytest_homeassistant.common import MockConfigEntry
from pytest_homeassistant.components.repairs import process_repair_fix_flow, start_repair_fix_flow
from pytest_homeassistant.typing import ClientSessionGenerator

from custom_components.opendot_ota import reports
from custom_components.opendot_ota.const import DOMAIN
from homeassistant.components.repairs import DOMAIN as REPAIRS_DOMAIN
from homeassistant.core import HomeAssistant
from homeassistant.helpers import issue_registry as ir
from homeassistant.setup import async_setup_component
from tests.controller import line
from tests.opendot_ota.conftest import Controller
from tests.opendot_ota.support import issues, refresh

OLD_DATA = {"device": "one", "label": "install 1.0", "request": "old"}


def old_issue(
    hass: HomeAssistant,
    entry: MockConfigEntry | None,
    issue_id: str = "outcome_unknown_old",
    **changes: Any,
) -> None:
    options: dict[str, Any] = {
        "breaks_in_ha_version": "2099.1.0",
        "config_entry_id": entry.entry_id if entry else None,
        "data": OLD_DATA,
        "is_fixable": False,
        "is_persistent": True,
        "issue_domain": "opendot_boot",
        "learn_more_url": "https://example.invalid/more",
        "severity": ir.IssueSeverity.ERROR,
        "translation_key": "outcome_unknown",
        "translation_placeholders": {"device": "one", "request": "install 1.0"},
    } | changes
    ir.async_create_issue(hass, DOMAIN, issue_id, **options)


def stored(hass: HomeAssistant, issue_id: str = "outcome_unknown_old") -> ir.IssueEntry:
    issue = ir.async_get(hass).async_get_issue(DOMAIN, issue_id)
    assert issue is not None
    return issue


async def test_an_old_outcome_unknown_issue_becomes_closable_and_keeps_its_other_fields(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    old_issue(hass, entry)
    before = stored(hass)
    reports.async_make_closable(hass)
    after = stored(hass)
    assert before.is_fixable is False
    assert after.is_fixable is True
    for field in (
        "breaks_in_ha_version",
        "config_entry_id",
        "created",
        "data",
        "is_persistent",
        "issue_domain",
        "learn_more_url",
        "severity",
        "translation_key",
        "translation_placeholders",
    ):
        assert getattr(after, field) == getattr(before, field), field
    assert after.severity is ir.IssueSeverity.ERROR


async def test_setting_up_the_entry_makes_an_old_issue_closable(
    hass: HomeAssistant, controller: Controller
) -> None:
    old_issue(hass, None)
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert await hass.config_entries.async_setup(added.entry_id)
    assert stored(hass).is_fixable is True


@pytest.mark.parametrize(
    ("issue_id", "changes"),
    [
        pytest.param("outcome_unknown_fixable", {"is_fixable": True}, id="already-closable"),
        pytest.param("outcome_unknown_nodata", {"data": None}, id="without-data"),
        pytest.param(
            "request_not_sent_one",
            {
                "translation_key": "request_not_sent",
                "data": {"device": "one", "label": "install", "request": None},
            },
            id="other-kind",
        ),
    ],
)
async def test_other_issues_are_not_touched_by_making_closable(
    hass: HomeAssistant, entry: MockConfigEntry, issue_id: str, changes: dict[str, Any]
) -> None:
    old_issue(hass, entry, issue_id, **changes)
    before = stored(hass, issue_id)
    reports.async_make_closable(hass)
    assert stored(hass, issue_id) == before


async def test_an_issue_of_another_domain_is_not_touched_by_making_closable(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    ir.async_create_issue(
        hass,
        "other",
        "outcome_unknown_x",
        data={"device": "one"},
        is_fixable=False,
        severity=ir.IssueSeverity.WARNING,
        translation_key="outcome_unknown",
    )
    reports.async_make_closable(hass)
    other = ir.async_get(hass).async_get_issue("other", "outcome_unknown_x")
    assert other is not None
    assert other.is_fixable is False


async def test_the_state_of_a_device_without_reports_is_ok(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    assert reports.async_state(hass, "one") == "ok"


async def test_an_unknown_outcome_comes_before_a_request_not_sent(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    assert reports.async_state(hass, "one") == "request_not_sent"
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.0", "r1")
    assert reports.async_state(hass, "one") == "outcome_unknown"
    assert reports.async_state(hass, "two") == "ok"
    assert reports.async_count(hass) == {"request_not_sent": 1, "outcome_unknown": 1}


async def test_a_not_sent_report_names_the_operation_and_the_version(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    reports.async_report_not_sent(hass, entry.entry_id, "two", "abandon", None)
    assert stored(hass, "request_not_sent_one").translation_placeholders == {
        "device": "one",
        "request": "install 1.0",
    }
    assert stored(hass, "request_not_sent_two").translation_placeholders == {
        "device": "two",
        "request": "abandon",
    }


async def test_a_not_sent_report_with_a_request_removes_its_unknown_outcome(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.0", "r1")
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "0.9", "r2")
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0", "r1")
    assert set(issues(hass)) == {"outcome_unknown_r2", "request_not_sent_one"}


async def test_an_answer_removes_the_not_sent_report_and_that_unknown_outcome_only(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    reports.async_report_not_sent(hass, entry.entry_id, "two", "install", "1.0")
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.0", "r1")
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "0.9", "r2")
    reports.async_answered(hass, "one", "r1", reports.async_not_sent(hass, "one"))
    assert set(issues(hass)) == {"request_not_sent_two", "outcome_unknown_r2"}


@pytest.mark.parametrize("entry_id", [None, "", "gone"])
async def test_a_report_for_a_missing_entry_is_not_linked_to_it(
    hass: HomeAssistant, entry: MockConfigEntry, entry_id: str | None
) -> None:
    reports.async_report_not_sent(hass, entry_id, "one", "install", "1.0")
    assert stored(hass, "request_not_sent_one").config_entry_id is None


async def test_an_unknown_outcome_for_a_missing_entry_is_not_linked_to_it(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    reports.async_report_unknown(hass, "gone", "two", "install", "1.0", "r1")
    assert stored(hass, "outcome_unknown_r1").config_entry_id is None


async def test_a_report_for_an_existing_entry_is_linked_to_it(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    assert stored(hass, "request_not_sent_one").config_entry_id == entry.entry_id


async def test_removing_the_entry_deletes_its_linked_reports_only(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.0", "r1")
    reports.async_report_not_sent(hass, "gone", "two", "install", "1.0")
    assert await hass.config_entries.async_remove(entry.entry_id)
    await hass.async_block_till_done()
    assert set(issues(hass)) == {"request_not_sent_two"}


async def test_resolving_deletes_known_requests_and_keeps_unknown_ones(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.0", "known")
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "0.9", "lost")
    controller.results["known"] = {"ok": True, "state": "open", "error": None}
    await refresh(entry)
    assert set(issues(hass)) == {"outcome_unknown_lost"}


@pytest.mark.parametrize(
    "answer",
    [b"junk\n", line({"ok": False, "error": "unknown_request"})],
    ids=["unreadable", "refused"],
)
async def test_resolving_stops_at_the_first_request_it_cannot_ask_about(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, answer: bytes
) -> None:
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.0", "first")
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "0.9", "second")
    controller.results["second"] = {"ok": True, "state": "done", "error": None}
    controller.raw["result"] = answer
    controller.asked.clear()
    await reports.async_resolve(hass, entry.runtime_data.client)
    assert controller.sent("result") == [["result", "first"]]
    assert set(issues(hass)) == {"outcome_unknown_first", "outcome_unknown_second"}


async def test_closing_an_unknown_outcome_in_repairs_removes_it_and_changes_nothing_else(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_client: ClientSessionGenerator,
) -> None:
    assert await async_setup_component(hass, REPAIRS_DOMAIN, {})
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.0", "r1")
    reports.async_report_not_sent(hass, entry.entry_id, "two", "install", "1.0")
    controller.asked.clear()
    client = await hass_client()
    started = await start_repair_fix_flow(client, DOMAIN, "outcome_unknown_r1")
    assert started["type"] == "form"
    assert started["step_id"] == "confirm"
    assert started["description_placeholders"] == {"device": "one", "request": "install 1.0"}
    assert "outcome_unknown_r1" in issues(hass)
    finished = await process_repair_fix_flow(client, started["flow_id"], {})
    assert finished["type"] == "create_entry"
    assert set(issues(hass)) == {"request_not_sent_two"}
    assert [
        asked for asked in controller.asked if asked.split()[0] not in ("status", "result")
    ] == []


async def test_closing_a_request_not_sent_in_repairs_removes_it(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    hass_client: ClientSessionGenerator,
) -> None:
    assert await async_setup_component(hass, REPAIRS_DOMAIN, {})
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    client = await hass_client()
    started = await start_repair_fix_flow(client, DOMAIN, "request_not_sent_one")
    assert started["step_id"] == "confirm"
    finished = await process_repair_fix_flow(client, started["flow_id"], {})
    assert finished["type"] == "create_entry"
    assert issues(hass) == {}

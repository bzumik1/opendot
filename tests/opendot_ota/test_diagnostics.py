import json
from typing import Any

import pytest
from pytest_homeassistant.common import MockConfigEntry
from pytest_homeassistant.typing import ClientSessionGenerator

from custom_components.opendot_ota import reports
from custom_components.opendot_ota.const import DOMAIN
from custom_components.opendot_ota.diagnostics import async_get_config_entry_diagnostics
from homeassistant.components.diagnostics import REDACTED
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.setup import async_setup_component
from tests.opendot_ota.conftest import FIT, Controller, status

SECRET_REQUEST = "req-7f3a9c-secret"
JOB = {"request": SECRET_REQUEST, "op": "install", "version": "1.1", "trial": True}


def last(error: str | None) -> dict[str, Any]:
    return {"request": "req-old-secret", "op": "install", "version": "1.0", "error": error}


async def fresh(hass: HomeAssistant, entry: MockConfigEntry, controller: Controller) -> None:
    await entry.runtime_data.async_refresh()
    await hass.async_block_till_done()


async def test_diagnostics_hide_device_ids_and_request_ids(
    hass: HomeAssistant, entry: MockConfigEntry, controller: Controller
) -> None:
    controller.devices = [
        status("echo-kitchen-9", job=JOB, last=last("trial_failed")),
        status("echo-attic-3"),
    ]
    await fresh(hass, entry, controller)
    data = await async_get_config_entry_diagnostics(hass, entry)
    text = json.dumps(data)
    assert "echo-kitchen-9" not in text
    assert "echo-attic-3" not in text
    assert SECRET_REQUEST not in text
    assert "req-old-secret" not in text
    assert sorted(data["devices"]) == ["device_1", "device_2"]
    assert data["devices"]["device_2"]["job"] == JOB | {"request": REDACTED}
    assert data["devices"]["device_1"]["last"] is None
    assert data["devices"]["device_2"]["last"]["request"] == REDACTED


async def test_diagnostics_number_devices_in_sorted_order(
    hass: HomeAssistant, entry: MockConfigEntry, controller: Controller
) -> None:
    controller.devices = [status("b-device", offer="2.0"), status("a-device", offer="1.5")]
    await fresh(hass, entry, controller)
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["devices"]["device_1"]["offer"] == "1.5"
    assert data["devices"]["device_2"]["offer"] == "2.0"


async def test_diagnostics_keep_the_technical_state(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["entry"] == {"state": "loaded", "version": 1}
    assert data["controller"] == {
        "last_update_success": True,
        "update_interval": 10.0,
    }
    assert data["open_reports"] == {"request_not_sent": 0, "outcome_unknown": 0}
    device = data["devices"]["device_1"]
    assert device["running"]["fit_sha256"] == FIT
    assert device["running"]["slot"] == "a"
    assert device["evidence"] == "simulated"
    assert device["versions"] == ["1.0", "1.1"]
    assert set(device) == {
        "evidence",
        "reachable",
        "running",
        "offer",
        "versions",
        "blocked",
        "previous",
        "job",
        "last",
        "reverted",
        "last_trial_refusal",
        "note",
    }


@pytest.mark.parametrize(
    ("code", "expected"),
    [
        ("trial_failed", "trial_failed"),
        ("abandoned", "abandoned"),
        ("unknown_build", "unknown_build"),
        ("trial_trial_failed", "trial_trial_failed"),
        ("run_transfer_unknown", "run_transfer_unknown"),
        ("approval_build_failed", "approval_build_failed"),
        ("commit_device_silent", "commit_device_silent"),
        ("reboot_device_undecided", "reboot_device_undecided"),
        ("device_refused:another-boot", "device_refused:another-boot"),
        ("trial_device_refused:another-boot", "trial_device_refused:another-boot"),
        ("outcome_uncertain:Timeout", "outcome_uncertain:Timeout"),
        ("statement_refused:Mismatch(Nonce)", "statement_refused:Mismatch(Nonce)"),
        ("run_statement_refused:Mismatch(Nonce)", "run_statement_refused:Mismatch(Nonce)"),
        ("device_refused:192.0.2.1", f"device_refused:{REDACTED}"),
        ("trial_device_refused:02:00:00:00:00:01", f"trial_device_refused:{REDACTED}"),
        ("outcome_uncertain:timeout after 30s", f"outcome_uncertain:{REDACTED}"),
        ("statement_refused:abc123", f"statement_refused:{REDACTED}"),
        ("statement_refused:Mismatch(Nonce1)", f"statement_refused:{REDACTED}"),
        ("device_refused:", f"device_refused:{REDACTED}"),
        ("device_refused:a\nb", f"device_refused:{REDACTED}"),
        ("device_refused", REDACTED),
        ("something_unknown", REDACTED),
        ("192.0.2.1", REDACTED),
        ("trial_", REDACTED),
        ("x:device_refused:y", REDACTED),
        ("other_device_refused:y", REDACTED),
        ("trial_trial_trial_failed", REDACTED),
        ("Trial_failed", REDACTED),
    ],
)
async def test_last_error_codes_are_redacted_unless_known(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    code: str,
    expected: str,
) -> None:
    controller.devices = [status("one", last=last(code))]
    await fresh(hass, entry, controller)
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["devices"]["device_1"]["last"]["error"] == expected


async def test_last_without_error_stays_none(
    hass: HomeAssistant, entry: MockConfigEntry, controller: Controller
) -> None:
    controller.devices = [status("one", last=last(None))]
    await fresh(hass, entry, controller)
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["devices"]["device_1"]["last"]["error"] is None


@pytest.mark.parametrize("field", ["last_trial_refusal", "note"])
@pytest.mark.parametrize(
    ("code", "expected"),
    [
        (None, None),
        ("device_silent", "device_silent"),
        ("device_refused:another-boot", "device_refused:another-boot"),
        ("device_refused:192.0.2.1", f"device_refused:{REDACTED}"),
        ("free text with 02:00:00:00:00:01", REDACTED),
    ],
)
async def test_trial_refusal_and_note_are_redacted_like_error_codes(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    field: str,
    code: str | None,
    expected: str | None,
) -> None:
    controller.devices = [status("one", **{field: code})]
    await fresh(hass, entry, controller)
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["devices"]["device_1"][field] == expected


async def test_diagnostics_count_open_reports(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.1")
    reports.async_report_not_sent(hass, entry.entry_id, "two", "rollback", None)
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.1", "r1")
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["open_reports"] == {"request_not_sent": 2, "outcome_unknown": 1}
    assert "r1" not in json.dumps(data)


async def test_diagnostics_show_a_failed_last_refresh_and_job_interval(
    hass: HomeAssistant, entry: MockConfigEntry, controller: Controller
) -> None:
    controller.devices = [status("one", job=JOB)]
    await fresh(hass, entry, controller)
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["controller"]["update_interval"] == 1.0
    await controller.stop()
    await entry.runtime_data.async_refresh()
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["controller"]["last_update_success"] is False


async def test_diagnostics_of_an_entry_that_is_not_loaded(hass: HomeAssistant) -> None:
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={})
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert added.state is ConfigEntryState.SETUP_RETRY
    data = await async_get_config_entry_diagnostics(hass, added)
    assert data == {
        "entry": {"state": "setup_retry", "version": 1},
        "open_reports": {"request_not_sent": 0, "outcome_unknown": 0},
    }


async def download(
    hass: HomeAssistant, hass_client: ClientSessionGenerator, entry: MockConfigEntry
) -> dict[str, Any]:
    assert await async_setup_component(hass, "diagnostics", {})
    await hass.async_block_till_done()
    client = await hass_client()
    response = await client.get(f"/api/diagnostics/config_entry/{entry.entry_id}")
    assert response.status == 200
    return dict(await response.json())


async def test_download_matches_the_function_and_hides_ids(
    hass: HomeAssistant,
    hass_client: ClientSessionGenerator,
    entry: MockConfigEntry,
    controller: Controller,
) -> None:
    controller.devices = [status("echo-kitchen-9", job=JOB, last=last("device_refused:192.0.2.1"))]
    await fresh(hass, entry, controller)
    payload = await download(hass, hass_client, entry)
    assert payload["data"] == json.loads(
        json.dumps(await async_get_config_entry_diagnostics(hass, entry))
    )
    text = json.dumps(payload["data"])
    assert "echo-kitchen-9" not in text
    assert SECRET_REQUEST not in text
    assert "192.0.2.1" not in text
    assert payload["data"]["devices"]["device_1"]["last"]["error"] == f"device_refused:{REDACTED}"


async def test_download_includes_the_repairs_issues_of_the_domain_on_its_own(
    hass: HomeAssistant,
    hass_client: ClientSessionGenerator,
    entry: MockConfigEntry,
) -> None:
    reports.async_report_unknown(hass, entry.entry_id, "one", "install", "1.1", "r1")
    payload = await download(hass, hass_client, entry)
    [issue] = payload["issues"]
    assert issue["domain"] == DOMAIN
    assert issue["issue_id"] == "outcome_unknown_r1"
    assert issue["translation_key"] == "outcome_unknown"
    assert "issues" not in payload["data"]
    assert "r1" not in json.dumps(payload["data"])

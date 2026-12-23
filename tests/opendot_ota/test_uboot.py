from typing import Any
from unittest.mock import patch

import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota.client import ControllerClient, Unavailable, parse_devices
from custom_components.opendot_ota.const import JOB_INTERVAL, JOB_LIMIT, UBOOT_JOB_LIMIT
from custom_components.opendot_ota.update import OtaUpdateEntity, UbootUpdateEntity
from homeassistant.auth.models import User
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError, ServiceValidationError
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers.entity_platform import async_get_platforms
from tests.opendot_ota.conftest import Controller, status
from tests.opendot_ota.support import call, issues, refresh

ENTITY = "update.one_u_boot"
OLD = "2026.10-1"
NEW = "2026.10-2"
JOB = {"request": "ab" * 8, "version": NEW, "trial": True}
LAST = {"request": "cd" * 8, "version": NEW, "error": "trial_failed"}


def loader(**changes: Any) -> dict[str, Any]:
    return {
        "running": OLD,
        "slot": "a",
        "state": "stable a",
        "offer": NEW,
        "versions": [OLD, NEW],
        "blocked": [],
        "job": None,
        "last": None,
        "note": None,
    } | changes


async def show(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, **changes: Any
) -> dict[str, Any]:
    controller.devices = [status("one", uboot=loader(**changes)), status("two")]
    await refresh(entry)
    await hass.async_block_till_done()
    state = hass.states.get(ENTITY)
    assert state is not None
    return dict(state.attributes)


def entity(hass: HomeAssistant) -> UbootUpdateEntity:
    found = next(
        platform.entities[ENTITY]
        for platform in async_get_platforms(hass, "opendot_ota")
        if ENTITY in platform.entities
    )
    assert isinstance(found, UbootUpdateEntity)
    return found


async def install(hass: HomeAssistant, user: User, **data: Any) -> None:
    await call(hass, "install", {"entity_id": ENTITY, **data}, user.id, domain="update")


def test_the_status_of_the_loader_is_parsed() -> None:
    full = loader(job=JOB, last=LAST, note="commit_unreachable", blocked=[NEW])
    devices = parse_devices({"devices": [status(uboot=full | {"extra": 1})]})
    assert devices["one"]["uboot"] == full


def test_a_loader_without_any_known_value_is_parsed() -> None:
    empty = loader(running=None, slot=None, state=None, offer=None, versions=[])
    assert parse_devices({"devices": [status(uboot=empty)]})["one"]["uboot"] == empty


@pytest.mark.parametrize("missing", list(loader()))
def test_a_loader_without_a_field_is_unreadable(missing: str) -> None:
    broken = {key: value for key, value in loader().items() if key != missing}
    with pytest.raises(Unavailable):
        parse_devices({"devices": [status(uboot=broken)]})


@pytest.mark.parametrize(
    "changes",
    [
        {"running": ""},
        {"slot": 1},
        {"state": ""},
        {"offer": ""},
        {"versions": None},
        {"blocked": [""]},
        {"job": {"request": "r1", "version": NEW}},
        {"job": JOB | {"trial": 1}},
        {"last": LAST | {"error": ""}},
        {"last": {"version": NEW, "error": None}},
        {"note": 5},
    ],
    ids=str,
)
def test_a_malformed_loader_is_unreadable(changes: dict[str, Any]) -> None:
    with pytest.raises(Unavailable):
        parse_devices({"devices": [status(uboot=loader(**changes))]})


async def test_only_a_device_that_reports_a_loader_has_the_entity(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    assert hass.states.get(ENTITY) is None
    await show(hass, controller, entry)
    registered = er.async_get(hass).async_get(ENTITY)
    assert registered is not None
    assert registered.unique_id == "one/uboot"
    assert hass.states.get("update.two_u_boot") is None


async def test_the_entity_survives_a_status_without_a_loader(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    caplog: pytest.LogCaptureFixture,
) -> None:
    await show(hass, controller, entry)
    controller.devices = [status("one"), status("two")]
    await refresh(entry)
    state = hass.states.get(ENTITY)
    assert state is not None
    assert state.state == "unavailable"
    gone = entity(hass)
    assert gone.installed_version is None
    assert gone.latest_version is None
    assert gone.in_progress is False
    assert gone.release_summary is None
    assert gone.extra_state_attributes is None
    with pytest.raises(HomeAssistantError) as refused:
        await gone.async_install(None, False)
    assert refused.value.translation_key == "unknown_device"
    system = hass.states.get("update.one")
    assert system is not None
    assert system.state == "on"
    await show(hass, controller, entry)
    state = hass.states.get(ENTITY)
    assert state is not None
    assert state.state == "on"
    assert "unique ID" not in caplog.text


async def test_the_entity_of_a_removed_device_comes_back_with_it(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    await show(hass, controller, entry)
    controller.devices = [status("two")]
    await refresh(entry)
    await hass.async_block_till_done()
    assert hass.states.get(ENTITY) is None
    assert (await show(hass, controller, entry))["installed_version"] == OLD


async def test_attributes_show_the_loader_and_its_trial(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    shown = await show(hass, controller, entry, job=JOB, last=LAST)
    assert shown["installed_version"] == OLD
    assert shown["latest_version"] == NEW
    assert shown["in_progress"] is True
    assert shown["title"] == "OpenDot U-Boot"
    assert {
        key: shown[key]
        for key in (
            "slot",
            "loader_state",
            "job_version",
            "job_phase",
            "versions",
            "blocked_versions",
            "last_version",
            "last_error",
            "note",
        )
    } == {
        "slot": "a",
        "loader_state": "stable a",
        "job_version": NEW,
        "job_phase": "trial",
        "versions": [OLD, NEW],
        "blocked_versions": [],
        "last_version": NEW,
        "last_error": "trial_failed",
        "note": None,
    }
    assert entry.runtime_data.update_interval == JOB_INTERVAL
    shown = await show(hass, controller, entry, job=JOB | {"trial": False})
    assert shown["job_phase"] == "preparing"
    shown = await show(hass, controller, entry)
    assert shown["job_phase"] is None
    assert shown["last_error"] is None


@pytest.mark.parametrize(
    ("changes", "expected"),
    [
        pytest.param({}, None, id="idle"),
        pytest.param({"job": JOB}, None, id="trial"),
        pytest.param(
            {"job": JOB, "note": "commit_unreachable"},
            "The controller could not verify reachability for this trial. It is withholding "
            "confirmation, so the device returns to its proven U-Boot by itself.",
            id="unreachable-trial",
        ),
        pytest.param({"job": JOB, "last": LAST}, None, id="old-failure-during-a-job"),
        pytest.param({"last": LAST | {"error": None}}, None, id="last-update-worked"),
        pytest.param(
            {"last": LAST, "blocked": [NEW]},
            f"Last U-Boot update to {NEW} failed: trial_failed. {NEW} is blocked on all devices.",
            id="failed-and-blocked",
        ),
        pytest.param(
            {"running": None, "note": "running_loader_unknown"},
            "The controller has no bundle of the U-Boot that runs, so it cannot update it. "
            "Add a signed bundle of that build.",
            id="no-bundle",
        ),
        pytest.param({"offer": None, "blocked": [NEW]}, None, id="nothing-offered"),
    ],
)
async def test_release_summary(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    changes: dict[str, Any],
    expected: str | None,
) -> None:
    assert (await show(hass, controller, entry, **changes))["release_summary"] == expected


async def test_an_install_names_the_loader_operation(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    await show(hass, controller, entry)
    await install(hass, hass_admin_user)
    await install(hass, hass_admin_user, version=OLD)
    assert [fields[2:] for fields in controller.sent("uboot-install")] == [
        ["one", NEW],
        ["one", OLD],
    ]
    assert controller.sent("install") == []
    assert issues(hass) == {}


async def test_an_install_without_an_offer_or_a_version_sends_nothing(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    await show(hass, controller, entry, offer=None)
    with pytest.raises(HomeAssistantError) as refused:
        await entity(hass).async_install(None, False)
    assert refused.value.translation_key == "unknown_build"
    assert controller.sent("uboot-install") == []


async def test_an_install_is_refused_without_a_user(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    await show(hass, controller, entry)
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, "install", {"entity_id": ENTITY}, None, domain="update")
    assert refused.value.translation_key == "operator_only"
    assert controller.sent("uboot-install") == []


@pytest.mark.parametrize(
    "code",
    [
        "another_loader_running",
        "running_loader_unknown",
        "stage_failed",
        "sync_failed",
        "trial_unknown",
    ],
)
async def test_a_failed_loader_job_is_translated(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
    code: str,
) -> None:
    await show(hass, controller, entry)
    controller.outcome = {"ok": True, "state": "failed", "error": code}
    with pytest.raises(HomeAssistantError) as failed:
        await install(hass, hass_admin_user)
    assert failed.value.translation_key == code
    assert failed.value.translation_placeholders == {"version": NEW, "code": code}


async def test_a_loader_job_may_take_longer_than_a_system_job(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    assert OtaUpdateEntity._job_limit == JOB_LIMIT
    assert UbootUpdateEntity._job_limit == UBOOT_JOB_LIMIT
    await show(hass, controller, entry)
    controller.outcome = {"ok": True, "state": "open", "error": None}
    with (
        patch.object(UbootUpdateEntity, "_job_limit", 0.01),
        pytest.raises(HomeAssistantError) as waited,
    ):
        await install(hass, hass_admin_user)
    assert waited.value.translation_key == "still_open"


async def test_allow_retry_names_the_loader_operation(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    await show(hass, controller, entry, blocked=[NEW])
    await call(hass, "allow_retry", {"entity_id": ENTITY, "version": NEW}, hass_admin_user.id)
    ((_, _, device, version),) = controller.sent("uboot-allow-retry")
    assert (device, version) == ("one", NEW)
    assert controller.sent("allow-retry") == []


@pytest.mark.parametrize("service", ["rollback", "abandon"])
async def test_a_loader_update_cannot_be_rolled_back_or_abandoned(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
    service: str,
) -> None:
    await show(hass, controller, entry, job=JOB)
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, service, {"entity_id": ENTITY}, hass_admin_user.id)
    assert refused.value.translation_key == "uboot_unsupported"
    assert controller.sent("rollback") == []
    assert controller.sent("abandon") == []


async def test_a_loader_request_that_was_not_sent_names_the_operation(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    await show(hass, controller, entry)
    await controller.stop()
    await refresh(entry)
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, "allow_retry", {"entity_id": ENTITY, "version": NEW}, hass_admin_user.id)
    assert refused.value.translation_key == "request_not_sent"
    (issue,) = issues(hass, "request_not_sent").values()
    assert issue.translation_placeholders == {
        "device": "one",
        "request": f"uboot-allow_retry {NEW}",
    }


async def test_the_client_sends_the_loader_operation_as_one_line(
    controller: Controller, hass: HomeAssistant
) -> None:
    request = await ControllerClient(str(controller.path)).send("uboot-install", "one", NEW)
    assert controller.asked == [f"uboot-install {request} one {NEW}"]

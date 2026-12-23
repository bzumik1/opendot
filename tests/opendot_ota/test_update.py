import asyncio
from collections.abc import AsyncIterator, Iterator
from typing import Any
from unittest.mock import patch

import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota import reports
from custom_components.opendot_ota.const import DOMAIN
from homeassistant.auth.models import User
from homeassistant.components.homeassistant.exposed_entities import async_expose_entity
from homeassistant.const import EVENT_HOMEASSISTANT_STOP
from homeassistant.core import CoreState, HomeAssistant
from homeassistant.exceptions import HomeAssistantError, ServiceValidationError
from homeassistant.helpers.entity_platform import async_get_platforms
from tests.opendot_ota.conftest import FIT, Controller, status
from tests.opendot_ota.support import call, issues, refresh

JOB = {"request": "ab" * 8, "op": "install", "version": "1.1", "trial": True}
BLOCKED = "{} is blocked on all devices."
REFUSALS = [
    "already_running",
    "attempt_open",
    "build_failed",
    "busy",
    "not_failed",
    "not_in_trial",
    "nothing_to_roll_back_to",
    "rollback_target_changed",
    "unknown_build",
    "unknown_device",
]
FAILURES = [
    "abandoned",
    "approval_not_available",
    "build_not_available",
    "device_not_committed",
    "device_silent",
    "device_undecided",
    "transfer_unknown",
    "trial_failed",
    "trial_not_started",
    "rollback_not_started",
    "rollback_guard_unsupported",
]


class Gate:
    def __init__(self, controller: Controller) -> None:
        self.controller = controller
        self.open = asyncio.Event()
        self.arrived = asyncio.Event()
        controller.answer = self.reply

    async def reply(self, request: str) -> bytes | None:
        if request.startswith("install"):
            self.arrived.set()
            await self.open.wait()
        return await self.controller.reply(request)


@pytest.fixture
async def gate(controller: Controller) -> AsyncIterator[Gate]:
    held = Gate(controller)
    yield held
    held.open.set()


@pytest.fixture
def quick() -> Iterator[None]:
    with (
        patch("custom_components.opendot_ota.client.SEND_PAUSE", 0),
        patch("custom_components.opendot_ota.client.JOB_PAUSE", 0.001),
    ):
        yield


async def install(hass: HomeAssistant, user: User | None, **data: Any) -> None:
    await call(
        hass,
        "install",
        {"entity_id": "update.one", **data},
        user and user.id,
        domain="update",
    )


def attributes(hass: HomeAssistant, entity: str = "update.one") -> dict[str, Any]:
    state = hass.states.get(entity)
    assert state is not None
    return dict(state.attributes)


async def show(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, **changes: Any
) -> dict[str, Any]:
    controller.devices = [status("one", **changes), status("two")]
    await refresh(entry)
    return attributes(hass)


async def summary(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, **changes: Any
) -> str | None:
    shown = await show(hass, controller, entry, **({"evidence": "device"} | changes))
    return shown.get("release_summary")


def last(operation: str, error: str | None, version: str = "1.1") -> dict[str, Any]:
    return {"request": "cd" * 8, "op": operation, "version": version, "error": error}


@pytest.mark.parametrize(
    ("offer", "state"),
    [("1.1", "on"), ("1.0", "off"), ("0.9", "on")],
    ids=["newer", "same", "older"],
)
async def test_state_follows_a_different_offer(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    offer: str,
    state: str,
) -> None:
    await show(hass, controller, entry, offer=offer)
    shown = hass.states.get("update.one")
    assert shown is not None
    assert shown.state == state
    assert shown.attributes["installed_version"] == "1.0"
    assert shown.attributes["latest_version"] == offer


async def test_an_unregistered_build_is_named_by_its_hash(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    running = status()["running"] | {"version": None}
    shown = await show(hass, controller, entry, running=running)
    assert shown["installed_version"] == f"unregistered-{FIT[:12]}"


async def test_a_device_without_a_known_running_system_has_no_installed_version(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    shown = await show(hass, controller, entry, running=None)
    state = hass.states.get("update.one")
    assert state is not None
    assert state.state == "unknown"
    assert shown["installed_version"] is None
    assert shown["latest_version"] == "1.1"
    assert shown["slot"] is None
    assert shown["boot_reason"] is None
    assert shown["committed"] is None
    assert shown["record_undecided"] is None
    assert shown["recovery_required"] is None


async def test_attributes_show_the_status_of_a_device_with_a_trial(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    shown = await show(
        hass,
        controller,
        entry,
        previous="0.9",
        job=JOB,
        last=last("rollback", "trial_failed", "0.9"),
        blocked=["1.2"],
        reverted=True,
        last_trial_refusal="storage",
        note="commit_unreachable",
    )
    assert {
        key: shown[key]
        for key in (
            "evidence",
            "reachable",
            "slot",
            "boot_reason",
            "committed",
            "record_undecided",
            "job",
            "job_version",
            "job_phase",
            "rollback_version",
            "versions",
            "blocked_versions",
            "last_operation",
            "last_version",
            "last_error",
            "last_trial_refusal",
            "reverted",
            "recovery_required",
            "note",
            "in_progress",
        )
    } == {
        "evidence": "simulated",
        "reachable": True,
        "slot": "a",
        "boot_reason": "normal",
        "committed": True,
        "record_undecided": False,
        "job": "install",
        "job_version": "1.1",
        "job_phase": "trial",
        "rollback_version": "0.9",
        "versions": ["1.0", "1.1"],
        "blocked_versions": ["1.2"],
        "last_operation": "rollback",
        "last_version": "0.9",
        "last_error": "trial_failed",
        "last_trial_refusal": "storage",
        "reverted": True,
        "recovery_required": False,
        "note": "commit_unreachable",
        "in_progress": True,
    }


async def test_attributes_of_an_idle_device_have_no_job_or_last_request(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    shown = await show(hass, controller, entry)
    assert shown["in_progress"] is False
    assert shown["job"] is None
    assert shown["job_version"] is None
    assert shown["job_phase"] is None
    assert shown["last_operation"] is None
    assert shown["last_version"] is None
    assert shown["last_error"] is None
    assert shown["rollback_version"] is None


async def test_a_job_that_is_not_a_trial_is_in_the_preparing_phase(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    shown = await show(hass, controller, entry, job=JOB | {"trial": False})
    assert shown["job_phase"] == "preparing"


async def test_the_entity_is_unavailable_while_the_controller_does_not_answer(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    await controller.stop()
    await refresh(entry)
    state = hass.states.get("update.one")
    assert state is not None
    assert state.state == "unavailable"
    assert "release_summary" not in state.attributes


@pytest.mark.parametrize("reason", ["fallback", "both-failing", "no-record"])
async def test_an_uncommitted_system_after_a_fallback_needs_recovery(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, reason: str
) -> None:
    running = status()["running"] | {"committed": False, "reason": reason}
    shown = await show(hass, controller, entry, evidence="device", running=running)
    assert shown["recovery_required"] is True
    assert shown["release_summary"] == "This device needs manual recovery before another update."


@pytest.mark.parametrize(
    "running",
    [
        {"committed": False, "reason": "normal"},
        {"committed": True, "reason": "fallback"},
    ],
    ids=["uncommitted-normal-boot", "committed-fallback"],
)
async def test_other_systems_do_not_need_recovery(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, running: dict[str, Any]
) -> None:
    shown = await show(hass, controller, entry, running=status()["running"] | running)
    assert shown["recovery_required"] is False


async def test_a_silent_device_has_no_recovery_verdict(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    running = status()["running"] | {"committed": False, "reason": "fallback"}
    shown = await show(hass, controller, entry, reachable=False, running=running)
    assert shown["recovery_required"] is None


@pytest.mark.parametrize(
    ("changes", "expected"),
    [
        pytest.param({"evidence": "simulated"}, "Simulated device.", id="simulated"),
        pytest.param({}, None, id="nothing-to-say"),
        pytest.param(
            {"job": JOB, "note": "approval_not_available"},
            "Trial approval is unavailable. The controller is withholding confirmation. "
            "Check the signed build list before the trial expires.",
            id="trial-approval-unavailable",
        ),
        pytest.param(
            {"job": JOB, "note": "commit_unreachable"},
            "The controller could not verify reachability for this trial boot. It is "
            "withholding confirmation. Check the device connection before the trial expires.",
            id="trial-unreachable",
        ),
        pytest.param(
            {"job": JOB | {"trial": False}, "note": "commit_unreachable"},
            None,
            id="unreachable-note-without-a-trial",
        ),
        pytest.param(
            {"reverted": True},
            "The last installed build fell back after its commit.",
            id="reverted",
        ),
        pytest.param(
            {"last": last("install", "approval_not_available")},
            "The controller could not verify approval for 1.1. Check the signed build list "
            "before retrying.",
            id="approval-unverified",
        ),
        pytest.param(
            {"last": last("install", "transfer_unknown")},
            "The controller could not confirm the transfer of 1.1. It did not request a "
            "trial boot or retry the transfer.",
            id="install-transfer-unknown",
        ),
        pytest.param(
            {"last": last("rollback", "transfer_unknown")},
            "Last rollback of 1.1 failed: transfer_unknown.",
            id="rollback-transfer-unknown-is-generic",
        ),
        pytest.param(
            {"last": last("install", "trial_failed")},
            "Last install of 1.1 failed: trial_failed.",
            id="install-failed",
        ),
        pytest.param(
            {"last": last("rollback", "device_silent")},
            "Last rollback of 1.1 failed: device_silent.",
            id="rollback-failed",
        ),
        pytest.param(
            {"last": last("allow-retry", "not_failed")},
            "Last allow-retry of 1.1 failed: not_failed.",
            id="other-operation-failed",
        ),
        pytest.param(
            {"last": last("abandon", "abandoned")},
            "Last abandon of 1.1 was abandoned.",
            id="other-operation-abandoned",
        ),
        pytest.param({"last": last("install", None)}, None, id="last-request-without-an-error"),
        pytest.param(
            {"reachable": False},
            "The device does not answer.",
            id="silent-device",
        ),
        pytest.param(
            {"offer": "1.1", "blocked": ["1.1"]},
            "1.1 is blocked on all devices.",
            id="blocked-offer",
        ),
        pytest.param({"offer": "1.1", "blocked": ["1.2"]}, None, id="other-build-blocked"),
    ],
)
async def test_release_summary_sentences(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    changes: dict[str, Any],
    expected: str | None,
) -> None:
    assert await summary(hass, controller, entry, **changes) == expected


@pytest.mark.parametrize(
    ("changes", "expected"),
    [
        pytest.param(
            {"job": JOB},
            "Last install of 1.1 was abandoned.",
            id="trial-still-open",
        ),
        pytest.param(
            {"running": None},
            "Last install of 1.1 was abandoned.",
            id="running-unknown",
        ),
        pytest.param(
            {"reachable": False},
            "Last install of 1.1 was abandoned. The device does not answer.",
            id="device-silent",
        ),
        pytest.param(
            {"running": status()["running"] | {"committed": False}},
            "Last install of 1.1 was abandoned. The last verified report did not confirm a "
            "committed build.",
            id="not-committed",
        ),
        pytest.param(
            {"running": status()["running"] | {"version": "1.1"}},
            "Last install of 1.1 was abandoned. The last verified report showed this version "
            "committed.",
            id="committed-the-abandoned-version",
        ),
        pytest.param({}, "Last install of 1.1 was abandoned.", id="committed-another-version"),
    ],
)
async def test_an_abandoned_request_is_explained_by_the_last_report(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    changes: dict[str, Any],
    expected: str,
) -> None:
    assert (
        await summary(hass, controller, entry, last=last("install", "abandoned"), **changes)
        == expected
    )


async def test_release_summary_sentences_are_joined_with_a_space(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    running = status()["running"] | {"committed": False, "reason": "fallback"}
    assert (
        await summary(
            hass,
            controller,
            entry,
            evidence="simulated",
            running=running,
            last=last("install", "trial_failed"),
            offer="1.1",
            blocked=["1.1"],
        )
        == "Simulated device. This device needs manual recovery before another update. "
        "Last install of 1.1 failed: trial_failed. 1.1 is blocked on all devices."
    )


async def test_a_blocked_offer_uses_the_short_sentence_when_the_long_one_does_not_fit(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    offer = "v" * 240
    assert await summary(hass, controller, entry, offer=offer, blocked=[offer]) == "Offer blocked."


async def test_the_short_blocked_sentence_follows_the_other_sentences_when_it_fits(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    failed = "Last install of " + "v" * 192 + " failed: trial_failed."
    assert len(failed) == 230
    assert (
        await summary(
            hass,
            controller,
            entry,
            last=last("install", "trial_failed", "v" * 192),
            offer="1.1",
            blocked=["1.1"],
        )
        == f"{failed} Offer blocked."
    )


async def test_no_blocked_sentence_is_added_when_none_fits_and_the_summary_is_cut(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    failed = "Last install of " + "v" * 300 + " failed: trial_failed."
    text = await summary(
        hass,
        controller,
        entry,
        last=last("install", "trial_failed", "v" * 300),
        offer="1.1",
        blocked=["1.1"],
    )
    assert text == failed[:255]
    assert text is not None
    assert len(text) == 255


async def test_the_summary_is_in_english_for_a_language_without_a_translation(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    hass.config.language = "cs"
    assert (
        await summary(hass, controller, entry, last=last("install", "trial_failed"))
        == "Last install of 1.1 failed: trial_failed."
    )


async def test_an_unavailable_entity_exposes_nothing(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> None:
    (platform,) = [
        platform for platform in async_get_platforms(hass, DOMAIN) if platform.domain == "update"
    ]
    entity = platform.entities["update.one"]
    await controller.stop()
    await refresh(entry)
    assert entity.available is False
    assert entity.installed_version is None
    assert entity.latest_version is None
    assert entity.in_progress is False
    assert entity.release_summary is None
    assert entity.extra_state_attributes is None


async def test_install_without_a_version_installs_the_offer(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    await install(hass, hass_admin_user)
    ((operation, request, device, version),) = controller.sent("install")
    assert (operation, device, version) == ("install", "one", "1.1")
    assert len(request) == 32
    assert issues(hass) == {}


async def test_install_with_a_version_installs_that_version(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    await install(hass, hass_admin_user, version="1.0")
    assert [fields[0::2] + fields[3:] for fields in controller.sent("install")] == [
        ["install", "one", "1.0"]
    ]


@pytest.mark.parametrize("operation", ["install", "rollback", "allow_retry", "abandon"])
async def test_an_install_or_service_is_refused_without_a_user(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    operation: str,
) -> None:
    controller.devices = [status("one", previous="0.9", job=JOB), status("two")]
    await refresh(entry)
    data: dict[str, Any] = {"entity_id": "update.one"}
    if operation == "allow_retry":
        data["version"] = "1.1"
    domain = "update" if operation == "install" else "opendot_ota"
    if operation == "install":
        controller.devices = [status("one"), status("two")]
        await refresh(entry)
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, operation, data, None, domain=domain)
    assert refused.value.translation_key == "operator_only"
    assert [
        asked for asked in controller.asked if asked.split()[0] not in ("status", "result")
    ] == []


async def test_an_install_is_refused_for_an_entity_exposed_to_an_assistant(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    async_expose_entity(hass, "conversation", "update.one", True)
    with pytest.raises(ServiceValidationError) as refused:
        await install(hass, hass_admin_user)
    assert refused.value.translation_key == "exposed_to_assistant"
    assert controller.sent("install") == []


@pytest.mark.parametrize("code", REFUSALS)
async def test_a_refusal_of_the_controller_is_translated(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
    code: str,
) -> None:
    controller.refusal = code
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user, version="1.0")
    assert refused.value.translation_key == code
    assert refused.value.translation_placeholders == {"version": "1.0", "code": code}
    assert issues(hass) == {}


async def test_an_unknown_refusal_is_reported_as_a_failed_job(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    controller.refusal = "something_new"
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user)
    assert refused.value.translation_key == "job_failed"
    assert refused.value.translation_placeholders == {"version": "1.1", "code": "something_new"}


@pytest.mark.parametrize("code", FAILURES)
async def test_a_failed_job_is_translated(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
    code: str,
) -> None:
    controller.outcome = {"ok": True, "state": "failed", "error": code}
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user)
    assert refused.value.translation_key == code
    assert refused.value.translation_placeholders == {"version": "1.1", "code": code}
    assert issues(hass) == {}


async def test_an_unknown_job_failure_is_reported_as_a_failed_job(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    controller.outcome = {"ok": True, "state": "failed", "error": "something_new"}
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user)
    assert refused.value.translation_key == "job_failed"
    assert refused.value.translation_placeholders == {"version": "1.1", "code": "something_new"}


async def test_a_rollback_that_could_not_start_the_trial_is_reported_as_not_started(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
) -> None:
    controller.devices = [status("one", previous="0.9"), status("two")]
    await refresh(entry)
    controller.outcome = {"ok": True, "state": "failed", "error": "trial_not_started"}
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, "rollback", {"entity_id": "update.one"}, hass_admin_user.id)
    assert refused.value.translation_key == "rollback_not_started"
    assert refused.value.translation_placeholders == {
        "version": "0.9",
        "code": "rollback_not_started",
    }


async def test_an_install_that_could_not_start_the_trial_keeps_its_own_message(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    controller.outcome = {"ok": True, "state": "failed", "error": "trial_not_started"}
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user)
    assert refused.value.translation_key == "trial_not_started"


async def test_a_controller_without_the_rollback_guard_is_reported_as_unsupported(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
) -> None:
    controller.devices = [status("one", previous="0.9"), status("two")]
    await refresh(entry)
    controller.refusal = "malformed"
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, "rollback", {"entity_id": "update.one"}, hass_admin_user.id)
    assert refused.value.translation_key == "rollback_guard_unsupported"


async def test_an_install_refused_by_the_controller_as_malformed_does_not_claim_nothing_was_sent(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    controller.refusal = "malformed"
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user, version="1.0")
    assert refused.value.translation_key == "job_failed"
    assert refused.value.translation_placeholders == {"version": "1.0", "code": "malformed"}


async def test_a_rollback_refusal_of_the_controller_keeps_its_code(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
) -> None:
    controller.devices = [status("one", previous="0.9"), status("two")]
    await refresh(entry)
    controller.refusal = "rollback_target_changed"
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, "rollback", {"entity_id": "update.one"}, hass_admin_user.id)
    assert refused.value.translation_key == "rollback_target_changed"
    assert refused.value.translation_placeholders == {
        "version": "0.9",
        "code": "rollback_target_changed",
    }


@pytest.mark.parametrize(
    ("changes", "code"),
    [({}, "nothing_to_roll_back_to"), ({"job": JOB}, "busy")],
    ids=["nothing-earlier", "job-open"],
)
async def test_a_rollback_without_a_target_is_refused_before_anything_is_sent(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
    changes: dict[str, Any],
    code: str,
) -> None:
    await show(hass, controller, entry, **changes)
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, "rollback", {"entity_id": "update.one"}, hass_admin_user.id)
    assert refused.value.translation_key == code
    assert refused.value.translation_placeholders == {"version": "-", "code": code}
    assert controller.sent("rollback") == []


async def test_abandon_without_an_open_trial_is_refused_before_anything_is_sent(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, "abandon", {"entity_id": "update.one"}, hass_admin_user.id)
    assert refused.value.translation_key == "not_in_trial"
    assert refused.value.translation_placeholders == {"version": "-", "code": "not_in_trial"}
    assert controller.sent("abandon") == []


async def test_a_version_the_client_cannot_ask_for_is_refused_and_never_sent(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user, version="1 0")
    assert refused.value.translation_key == "malformed"
    assert controller.sent("install") == []
    assert issues(hass) == {}


async def test_a_version_the_client_cannot_ask_for_keeps_an_existing_not_sent_issue(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    with pytest.raises(HomeAssistantError):
        await install(hass, hass_admin_user, version="1 0")
    assert list(issues(hass, "request_not_sent")) == ["request_not_sent_one"]


async def test_an_answer_of_the_controller_clears_the_not_sent_issue(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    controller.refusal = "busy"
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user)
    assert refused.value.translation_key == "busy"
    assert issues(hass) == {}


async def test_an_accepted_install_clears_the_not_sent_issue(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "install", "1.0")
    await install(hass, hass_admin_user)
    assert issues(hass) == {}


@pytest.mark.usefixtures("quick")
async def test_a_refused_connection_leaves_a_not_sent_issue(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    await controller.stop()
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user, version="1.0")
    assert refused.value.translation_key == "request_not_sent"
    assert list(issues(hass)) == ["request_not_sent_one"]
    issue = issues(hass)["request_not_sent_one"]
    assert issue.is_fixable
    assert issue.config_entry_id == entry.entry_id
    assert issue.translation_placeholders == {"device": "one", "request": "install 1.0"}
    assert controller.sent("install") == []


@pytest.mark.usefixtures("quick")
async def test_a_lost_answer_is_looked_up_by_the_request_id(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    async def lose(request: str) -> bytes | None:
        reply = await Controller.reply(controller, request)
        return None if request.startswith("install") else reply

    controller.answer = lose
    await install(hass, hass_admin_user)
    (sent,) = controller.sent("install")
    assert f"result {sent[1]}" in controller.asked
    assert issues(hass) == {}


@pytest.mark.usefixtures("quick")
async def test_an_unknown_outcome_leaves_an_issue_for_the_request(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    controller.raw["install"] = None
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user, version="1.0")
    assert refused.value.translation_key == "outcome_unknown"
    (sent,) = controller.sent("install")
    reported = issues(hass)
    assert list(reported) == [f"outcome_unknown_{sent[1]}"]
    issue = reported[f"outcome_unknown_{sent[1]}"]
    assert issue.is_fixable
    assert issue.config_entry_id == entry.entry_id
    assert issue.data is not None
    assert issue.data.items() >= {
        ("device", "one"),
        ("label", "install 1.0"),
        ("request", sent[1]),
    }
    assert issue.translation_placeholders == {"device": "one", "request": "install 1.0"}


@pytest.mark.usefixtures("quick")
async def test_an_accepted_job_that_stays_open_is_reported_as_still_open(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    controller.outcome = {"ok": True, "state": "open", "error": None}

    async def ignore_cut_connections(request: str) -> bytes | None:
        return await controller.reply(request) if request else None

    controller.answer = ignore_cut_connections
    with (
        patch("custom_components.opendot_ota.update.OtaUpdateEntity._job_limit", 0.02),
        pytest.raises(HomeAssistantError) as refused,
    ):
        await install(hass, hass_admin_user)
    assert refused.value.translation_key == "still_open"
    assert issues(hass) == {}


@pytest.mark.usefixtures("quick")
async def test_a_lost_job_result_is_an_unknown_outcome(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    controller.outcome = {"ok": True, "state": "unknown", "error": None}
    with pytest.raises(HomeAssistantError) as refused:
        await install(hass, hass_admin_user)
    assert refused.value.translation_key == "outcome_unknown"
    (sent,) = controller.sent("install")
    assert list(issues(hass)) == [f"outcome_unknown_{sent[1]}"]


async def test_allow_retry_is_sent_without_waiting_for_a_result(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    await call(
        hass,
        "allow_retry",
        {"entity_id": "update.one", "version": "1.1"},
        hass_admin_user.id,
    )
    ((operation, request, device, version),) = controller.sent("allow-retry")
    assert (operation, device, version) == ("allow-retry", "one", "1.1")
    assert f"result {request}" not in controller.asked


async def test_cancelling_a_call_that_waits_for_an_answer_leaves_an_unknown_outcome(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    gate: Gate,
    hass_admin_user: User,
) -> None:
    task = hass.async_create_task(install(hass, hass_admin_user))
    async with asyncio.timeout(2):
        await gate.arrived.wait()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert task.cancelled()
    (sent,) = controller.sent("install")
    assert list(issues(hass)) == [f"outcome_unknown_{sent[1]}"]
    assert issues(hass)[f"outcome_unknown_{sent[1]}"].translation_placeholders == {
        "device": "one",
        "request": "install 1.1",
    }


def old_unknown(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    reports.async_report_unknown(hass, entry.entry_id, "two", "install", "0.9", "old")


@pytest.mark.parametrize("refusal", [None, "busy"], ids=["accepted", "refused"])
async def test_the_answer_after_a_stop_removes_exactly_the_issue_of_that_request(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    gate: Gate,
    hass_admin_user: User,
    refusal: str | None,
) -> None:
    old_unknown(hass, entry)
    task = hass.async_create_task(install(hass, hass_admin_user))
    async with asyncio.timeout(2):
        await gate.arrived.wait()
    (sent,) = controller.sent("install")
    hass.bus.async_fire(EVENT_HOMEASSISTANT_STOP)
    assert set(issues(hass)) == {"outcome_unknown_old", f"outcome_unknown_{sent[1]}"}
    controller.refusal = refusal
    gate.open.set()
    if refusal:
        with pytest.raises(HomeAssistantError):
            await task
    else:
        await task
    assert list(issues(hass)) == ["outcome_unknown_old"]


async def test_a_request_that_turns_out_not_sent_after_a_stop_is_reported_as_not_sent(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    old_unknown(hass, entry)
    await controller.stop()
    started = asyncio.Event()
    client = entry.runtime_data.client
    send = client.send

    async def announced(*fields: str, **named: Any) -> str:
        started.set()
        return await send(*fields, **named)

    with (
        patch("custom_components.opendot_ota.client.SEND_PAUSE", 0.02),
        patch.object(client, "send", announced),
    ):
        task = hass.async_create_task(install(hass, hass_admin_user))
        async with asyncio.timeout(2):
            await started.wait()
        hass.bus.async_fire(EVENT_HOMEASSISTANT_STOP)
        assert len(issues(hass, "outcome_unknown")) == 2
        with pytest.raises(HomeAssistantError) as refused:
            await task
    assert refused.value.translation_key == "request_not_sent"
    assert set(issues(hass)) == {"outcome_unknown_old", "request_not_sent_one"}


async def test_a_request_during_shutdown_sends_nothing_and_is_reported_as_not_sent(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry, hass_admin_user: User
) -> None:
    hass.set_state(CoreState.stopping)
    try:
        with pytest.raises(HomeAssistantError) as refused:
            await install(hass, hass_admin_user)
    finally:
        hass.set_state(CoreState.running)
    assert refused.value.translation_key == "request_not_sent"
    assert controller.sent("install") == []
    assert list(issues(hass)) == ["request_not_sent_one"]


@pytest.mark.parametrize("fault", [None, "busy", "gone"], ids=["accepted", "refused", "not-sent"])
@pytest.mark.usefixtures("quick")
async def test_a_finished_request_is_not_reported_at_a_later_stop(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
    fault: str | None,
) -> None:
    if fault == "gone":
        await controller.stop()
    controller.refusal = "busy" if fault == "busy" else None
    if fault:
        with pytest.raises(HomeAssistantError):
            await install(hass, hass_admin_user)
    else:
        await install(hass, hass_admin_user)
    hass.bus.async_fire(EVENT_HOMEASSISTANT_STOP)
    assert issues(hass, "outcome_unknown") == {}


@pytest.mark.parametrize("refusal", [None, "busy"], ids=["accepted", "refused"])
@pytest.mark.usefixtures("quick")
async def test_a_stop_during_the_refresh_after_the_answer_reports_nothing(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    hass_admin_user: User,
    refusal: str | None,
) -> None:
    controller.refusal = refusal
    refreshed = 0

    async def stopping() -> None:
        nonlocal refreshed
        refreshed += 1
        hass.bus.async_fire(EVENT_HOMEASSISTANT_STOP)

    with patch.object(entry.runtime_data, "async_refresh", stopping):
        if refusal:
            with pytest.raises(HomeAssistantError):
                await install(hass, hass_admin_user)
        else:
            await install(hass, hass_admin_user)
    assert refreshed
    assert issues(hass, "outcome_unknown") == {}


async def test_a_request_that_waits_during_a_reload_is_still_reported_at_a_stop(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    gate: Gate,
    hass_admin_user: User,
) -> None:
    task = hass.async_create_task(install(hass, hass_admin_user))
    async with asyncio.timeout(2):
        await gate.arrived.wait()
    assert await hass.config_entries.async_unload(entry.entry_id)
    hass.bus.async_fire(EVENT_HOMEASSISTANT_STOP)
    (sent,) = controller.sent("install")
    assert list(issues(hass)) == [f"outcome_unknown_{sent[1]}"]
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task


@pytest.mark.parametrize("refusal", [None, "busy"], ids=["accepted", "refused"])
async def test_an_answer_keeps_a_not_sent_issue_of_a_newer_request(
    hass: HomeAssistant,
    controller: Controller,
    entry: MockConfigEntry,
    gate: Gate,
    hass_admin_user: User,
    refusal: str | None,
) -> None:
    reports.async_report_not_sent(hass, entry.entry_id, "one", "allow-retry", "1.1")
    task = hass.async_create_task(install(hass, hass_admin_user))
    async with asyncio.timeout(2):
        await gate.arrived.wait()
    reports.async_report_not_sent(hass, entry.entry_id, "one", "allow-retry", "1.1")
    controller.refusal = refusal
    gate.open.set()
    if refusal:
        with pytest.raises(HomeAssistantError):
            await task
    else:
        await task
    assert list(issues(hass)) == ["request_not_sent_one"]

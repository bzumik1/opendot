from collections.abc import Callable, Iterator
from contextlib import contextmanager
import logging
from typing import Any
from unittest.mock import MagicMock

import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota.const import DOMAIN
from homeassistant.auth.models import User
from homeassistant.components.homeassistant.exposed_entities import async_expose_entity
from homeassistant.const import EVENT_CALL_SERVICE
from homeassistant.core import Context, HomeAssistant
from homeassistant.exceptions import HomeAssistantError, ServiceValidationError, Unauthorized
from homeassistant.helpers import device_registry as dr, entity_registry as er
from homeassistant.helpers.chat_session import current_session
from homeassistant.helpers.script import script_stack_cv
from homeassistant.setup import async_setup_component
from tests.opendot_ota.conftest import Controller, status
from tests.opendot_ota.support import call, issues, refresh

JOB = {"request": "ab" * 8, "op": "install", "version": "1.1", "trial": True}
OPERATIONS = ("rollback", "allow-retry", "abandon")
SERVICES = [
    ("rollback", {}),
    ("allow_retry", {"version": "1.2"}),
    ("abandon", {}),
]


@contextmanager
def script_run(*stack: str) -> Iterator[None]:
    token = script_stack_cv.set(list(stack))
    try:
        yield
    finally:
        script_stack_cv.reset(token)


@contextmanager
def conversation() -> Iterator[None]:
    token = current_session.set(MagicMock())
    try:
        yield
    finally:
        current_session.reset(token)


def commands(controller: Controller) -> list[list[str]]:
    return [fields for asked in controller.asked if (fields := asked.split())[0] in OPERATIONS]


async def stop_controller(controller: Controller, entry: MockConfigEntry) -> None:
    await controller.stop()
    await refresh(entry)


@pytest.fixture
async def ready(
    hass: HomeAssistant, controller: Controller, entry: MockConfigEntry
) -> MockConfigEntry:
    controller.devices = [
        status("one", previous="0.9", job=JOB),
        status("two", previous="0.8"),
    ]
    await refresh(entry)
    controller.asked.clear()
    return entry


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(
    ("service", "data", "expected"),
    [
        ("rollback", {}, [["rollback", "one", "0.9"]]),
        ("allow_retry", {"version": "1.2"}, [["allow-retry", "one", "1.2"]]),
        ("abandon", {}, [["abandon", "one", JOB["request"]]]),
    ],
)
async def test_services_send_exactly_one_request_for_the_target(
    hass: HomeAssistant,
    controller: Controller,
    hass_admin_user: User,
    service: str,
    data: dict[str, Any],
    expected: list[list[str]],
) -> None:
    await call(hass, service, {"entity_id": "update.one", **data}, hass_admin_user.id)
    sent = commands(controller)
    assert [[fields[0], *fields[2:]] for fields in sent] == expected
    assert len(sent[0][1]) == 32


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(("service", "data"), SERVICES)
async def test_services_are_refused_for_a_user_who_is_not_an_administrator(
    hass: HomeAssistant,
    controller: Controller,
    hass_read_only_user: User,
    service: str,
    data: dict[str, Any],
) -> None:
    with pytest.raises(Unauthorized):
        await call(hass, service, {"entity_id": "update.one", **data}, hass_read_only_user.id)
    assert commands(controller) == []


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(("service", "data"), SERVICES)
@pytest.mark.parametrize(
    "situation",
    [
        pytest.param(lambda: script_run("script.night"), id="script"),
        pytest.param(
            lambda: script_run("websocket_api.call_service", "automation.night"),
            id="websocket-then-automation",
        ),
        pytest.param(conversation, id="conversation"),
    ],
)
async def test_services_are_refused_inside_a_script_or_a_conversation(
    hass: HomeAssistant,
    controller: Controller,
    hass_admin_user: User,
    service: str,
    data: dict[str, Any],
    situation: Callable[[], Any],
) -> None:
    with situation(), pytest.raises(ServiceValidationError) as refused:
        await call(hass, service, {"entity_id": "update.one", **data}, hass_admin_user.id)
    assert refused.value.translation_key == "operator_only"
    assert commands(controller) == []


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(("service", "data"), SERVICES)
async def test_services_are_refused_without_a_user(
    hass: HomeAssistant, controller: Controller, service: str, data: dict[str, Any]
) -> None:
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, service, {"entity_id": "update.one", **data}, None)
    assert refused.value.translation_key == "operator_only"
    assert commands(controller) == []


@pytest.mark.usefixtures("ready")
async def test_rollback_is_allowed_for_a_websocket_api_run(
    hass: HomeAssistant, controller: Controller, hass_admin_user: User
) -> None:
    with script_run("websocket_api.call_service"):
        await call(hass, "rollback", {"entity_id": "update.one"}, hass_admin_user.id)
    assert [fields[2:] for fields in commands(controller)] == [["one", "0.9"]]


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(
    "target",
    [
        pytest.param({"entity_id": "light.x"}, id="foreign"),
        pytest.param({"entity_id": ["update.one", "light.x"]}, id="foreign-with-ours"),
        pytest.param({"entity_id": "update.nope"}, id="unknown"),
        pytest.param({"entity_id": "sensor.one_last_request"}, id="own-sensor"),
        pytest.param(
            {"entity_id": "all", "exclude": {"entity_id": ["update.one", "update.two"]}},
            id="all-excluded",
        ),
    ],
)
async def test_a_target_that_is_not_an_update_entity_of_ours_sends_nothing(
    hass: HomeAssistant, controller: Controller, hass_admin_user: User, target: dict[str, Any]
) -> None:
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, "rollback", target, hass_admin_user.id)
    assert refused.value.translation_key == "unknown_target"
    assert commands(controller) == []
    assert issues(hass) == {}


async def test_a_device_target_selects_no_update_entity(
    hass: HomeAssistant, controller: Controller, ready: MockConfigEntry, hass_admin_user: User
) -> None:
    (device,) = [
        device
        for device in dr.async_entries_for_config_entry(dr.async_get(hass), ready.entry_id)
        if (DOMAIN, "one") in device.identifiers
    ]
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, "rollback", {"device_id": device.id}, hass_admin_user.id)
    assert refused.value.translation_key == "unknown_target"
    assert commands(controller) == []


@pytest.mark.usefixtures("ready")
async def test_a_disabled_update_entity_is_not_a_target(
    hass: HomeAssistant, controller: Controller, hass_admin_user: User
) -> None:
    er.async_get(hass).async_update_entity("update.one", disabled_by=er.RegistryEntryDisabler.USER)
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, "rollback", {"entity_id": "update.one"}, hass_admin_user.id)
    assert refused.value.translation_key == "unknown_target"
    assert commands(controller) == []


@pytest.mark.usefixtures("ready")
async def test_a_group_of_our_update_entities_is_a_target(
    hass: HomeAssistant, controller: Controller, hass_admin_user: User
) -> None:
    assert await async_setup_component(
        hass, "group", {"group": {"ours": {"entities": ["update.one", "update.two"]}}}
    )
    await hass.async_block_till_done()
    await call(hass, "rollback", {"entity_id": "group.ours"}, hass_admin_user.id)
    assert sorted(fields[2:] for fields in commands(controller)) == [
        ["one", "0.9"],
        ["two", "0.8"],
    ]


@pytest.mark.usefixtures("ready")
async def test_a_group_with_a_foreign_entity_is_refused(
    hass: HomeAssistant, controller: Controller, hass_admin_user: User
) -> None:
    hass.states.async_set("light.x", "on")
    assert await async_setup_component(
        hass, "group", {"group": {"mixed": {"entities": ["update.one", "light.x"]}}}
    )
    await hass.async_block_till_done()
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, "rollback", {"entity_id": "group.mixed"}, hass_admin_user.id)
    assert refused.value.translation_key == "unknown_target"
    assert commands(controller) == []


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(
    ("target", "devices"),
    [
        pytest.param({"entity_id": "all"}, ["one", "two"], id="all"),
        pytest.param(
            {"entity_id": "all", "exclude": {"entity_id": "update.two"}}, ["one"], id="exclusion"
        ),
        pytest.param(
            {"entity_id": "all", "exclude": {"entity_id": "light.x"}},
            ["one", "two"],
            id="foreign-exclusion",
        ),
    ],
)
async def test_all_selects_our_update_entities_without_the_excluded(
    hass: HomeAssistant,
    controller: Controller,
    hass_admin_user: User,
    target: dict[str, Any],
    devices: list[str],
) -> None:
    await call(hass, "rollback", target, hass_admin_user.id)
    assert sorted(fields[2] for fields in commands(controller)) == devices


@pytest.mark.parametrize(
    ("service", "data", "label"),
    [
        ("rollback", {}, "rollback"),
        ("allow_retry", {"version": "1.2"}, "allow_retry 1.2"),
        ("abandon", {}, "abandon"),
    ],
)
async def test_an_unavailable_device_sends_nothing_and_leaves_a_repairs_issue(
    hass: HomeAssistant,
    controller: Controller,
    ready: MockConfigEntry,
    hass_admin_user: User,
    service: str,
    data: dict[str, Any],
    label: str,
) -> None:
    await stop_controller(controller, ready)
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, service, {"entity_id": "update.one", **data}, hass_admin_user.id)
    assert refused.value.translation_key == "request_not_sent"
    assert commands(controller) == []
    reported = issues(hass, "request_not_sent")
    assert list(reported) == ["request_not_sent_one"]
    issue = reported["request_not_sent_one"]
    assert issue.is_fixable
    assert issue.config_entry_id == ready.entry_id
    assert issue.translation_placeholders == {"device": "one", "request": label}


async def test_an_unloaded_entry_sends_nothing_and_leaves_a_repairs_issue(
    hass: HomeAssistant, controller: Controller, ready: MockConfigEntry, hass_admin_user: User
) -> None:
    assert await hass.config_entries.async_unload(ready.entry_id)
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, "rollback", {"entity_id": "update.one"}, hass_admin_user.id)
    assert refused.value.translation_key == "request_not_sent"
    assert commands(controller) == []
    assert list(issues(hass, "request_not_sent")) == ["request_not_sent_one"]


async def test_all_with_unavailable_devices_reports_each_and_sends_nothing(
    hass: HomeAssistant, controller: Controller, ready: MockConfigEntry, hass_admin_user: User
) -> None:
    await stop_controller(controller, ready)
    with pytest.raises(HomeAssistantError) as refused:
        await call(hass, "rollback", {"entity_id": "all"}, hass_admin_user.id)
    assert refused.value.translation_key == "request_not_sent"
    assert commands(controller) == []
    assert sorted(issues(hass, "request_not_sent")) == [
        "request_not_sent_one",
        "request_not_sent_two",
    ]


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(
    ("service", "data"),
    [("rollback", {}), ("allow_retry", {"version": "1.2"}), ("abandon", {})],
)
async def test_an_entity_exposed_to_an_assistant_sends_nothing(
    hass: HomeAssistant,
    controller: Controller,
    hass_admin_user: User,
    service: str,
    data: dict[str, Any],
) -> None:
    async_expose_entity(hass, "conversation", "update.one", True)
    with pytest.raises(ServiceValidationError) as refused:
        await call(hass, service, {"entity_id": "update.one", **data}, hass_admin_user.id)
    assert refused.value.translation_key == "exposed_to_assistant"
    assert commands(controller) == []


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(
    "service_data",
    [{"entity_id": "update.one"}, {"entity_id": "update.one", "version": "1.1"}],
    ids=["offer", "version"],
)
async def test_a_skipped_install_is_reported_for_an_administrator(
    hass: HomeAssistant,
    controller: Controller,
    ready: MockConfigEntry,
    hass_admin_user: User,
    service_data: dict[str, Any],
) -> None:
    await stop_controller(controller, ready)
    await call(hass, "install", service_data, hass_admin_user.id, domain="update")
    await hass.async_block_till_done()
    reported = issues(hass, "request_not_sent")
    assert list(reported) == ["request_not_sent_one"]
    assert reported["request_not_sent_one"].translation_placeholders == {
        "device": "one",
        "request": f"install {service_data['version']}" if "version" in service_data else "install",
    }
    assert reported["request_not_sent_one"].config_entry_id == ready.entry_id
    assert commands(controller) == []


async def fire_install(hass: HomeAssistant, user_id: str | None, data: Any = ...) -> None:
    event: dict[str, Any] = {"domain": "update", "service": "install"}
    if data is not ...:
        event["service_data"] = data
    hass.bus.async_fire(EVENT_CALL_SERVICE, event, context=Context(user_id=user_id))
    await hass.async_block_till_done()


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize("who", ["non-admin", "none", "unknown"])
async def test_a_skipped_install_is_not_reported_for_anyone_but_an_administrator(
    hass: HomeAssistant,
    controller: Controller,
    ready: MockConfigEntry,
    hass_read_only_user: User,
    who: str,
) -> None:
    await stop_controller(controller, ready)
    user_id = {"non-admin": hass_read_only_user.id, "none": None, "unknown": "f" * 32}[who]
    await fire_install(hass, user_id, {"entity_id": "update.one"})
    assert issues(hass) == {}


@pytest.mark.usefixtures("ready")
async def test_a_skipped_install_is_not_reported_inside_a_script(
    hass: HomeAssistant, controller: Controller, ready: MockConfigEntry, hass_admin_user: User
) -> None:
    await stop_controller(controller, ready)
    with script_run("script.night"):
        await fire_install(hass, hass_admin_user.id, {"entity_id": "update.one"})
    assert issues(hass) == {}


@pytest.mark.usefixtures("ready")
async def test_an_install_of_an_available_device_is_not_reported(
    hass: HomeAssistant, controller: Controller, hass_admin_user: User
) -> None:
    await call(hass, "install", {"entity_id": "update.two"}, hass_admin_user.id, domain="update")
    await hass.async_block_till_done()
    assert issues(hass) == {}
    assert len(controller.sent("install")) == 1


@pytest.mark.usefixtures("ready")
async def test_an_install_of_a_foreign_entity_is_not_reported(
    hass: HomeAssistant, controller: Controller, ready: MockConfigEntry, hass_admin_user: User
) -> None:
    await stop_controller(controller, ready)
    await fire_install(hass, hass_admin_user.id, {"entity_id": "update.foreign"})
    assert issues(hass) == {}


@pytest.mark.usefixtures("ready")
@pytest.mark.parametrize(
    "data",
    [
        pytest.param(None, id="none"),
        pytest.param([{"entity_id": "update.one"}], id="list"),
        pytest.param("update.one", id="string"),
        pytest.param(..., id="missing"),
        pytest.param({"entity_id": 5}, id="entity-id-number"),
    ],
)
async def test_a_malformed_install_event_is_ignored_and_a_later_one_still_works(
    hass: HomeAssistant,
    controller: Controller,
    ready: MockConfigEntry,
    hass_admin_user: User,
    caplog: pytest.LogCaptureFixture,
    data: Any,
) -> None:
    await stop_controller(controller, ready)
    caplog.set_level(logging.DEBUG)
    caplog.clear()
    await fire_install(hass, hass_admin_user.id, data)
    assert issues(hass) == {}
    assert not [record for record in caplog.records if record.levelno >= logging.WARNING]
    await fire_install(hass, hass_admin_user.id, {"entity_id": "update.one"})
    assert list(issues(hass, "request_not_sent")) == ["request_not_sent_one"]


@pytest.mark.usefixtures("ready")
async def test_a_service_event_without_a_domain_is_ignored(
    hass: HomeAssistant,
    controller: Controller,
    ready: MockConfigEntry,
    hass_admin_user: User,
    caplog: pytest.LogCaptureFixture,
) -> None:
    await stop_controller(controller, ready)
    caplog.clear()
    hass.bus.async_fire(
        EVENT_CALL_SERVICE,
        {"service": "install", "service_data": {"entity_id": "update.one"}},
        context=Context(user_id=hass_admin_user.id),
    )
    await hass.async_block_till_done()
    assert issues(hass) == {}
    assert not [record for record in caplog.records if record.levelno >= logging.WARNING]
    await fire_install(hass, hass_admin_user.id, {"entity_id": "update.one"})
    assert list(issues(hass, "request_not_sent")) == ["request_not_sent_one"]

import asyncio
from typing import Any

import pytest
from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_boot.const import CONF_PUBLIC_KEY, DOMAIN
from homeassistant import config_entries
from homeassistant.config_entries import ConfigEntryState
from homeassistant.const import CONF_NAME
from homeassistant.core import HomeAssistant
from homeassistant.data_entry_flow import FlowResultType
from homeassistant.helpers import device_registry as dr, entity_registry as er
from tests.opendot_boot.conftest import (
    KEY,
    NAME,
    OTHER_KEY,
    SENSOR,
    BootController,
    answer,
    encode,
    make_entry,
    socket_file,
)

INPUT = {CONF_NAME: NAME, CONF_PUBLIC_KEY: KEY}


async def start(hass: HomeAssistant) -> config_entries.ConfigFlowResult:
    return await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": config_entries.SOURCE_USER}
    )


async def submit(
    hass: HomeAssistant, result: config_entries.ConfigFlowResult, user_input: dict[str, Any]
) -> config_entries.ConfigFlowResult:
    return await hass.config_entries.flow.async_configure(result["flow_id"], user_input)


def suggested(result: config_entries.ConfigFlowResult) -> dict[str, Any]:
    schema = result["data_schema"]
    assert schema is not None
    return {
        str(key): key.description.get("suggested_value") for key in schema.schema if key.description
    }


async def test_user_step_shows_a_form_with_both_fields(hass: HomeAssistant) -> None:
    result = await start(hass)
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "user"
    assert result["errors"] == {}
    schema = result["data_schema"]
    assert schema is not None
    assert {str(key) for key in schema.schema} == {CONF_NAME, CONF_PUBLIC_KEY}


async def test_user_step_creates_the_entry_after_a_probe(
    hass: HomeAssistant, controller: BootController
) -> None:
    result = await submit(hass, await start(hass), INPUT)
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["title"] == "OpenDot bench"
    assert result["data"] == INPUT
    assert result["result"].unique_id == KEY
    assert controller.asked[0] == "observe"
    await hass.async_block_till_done()
    assert result["result"].state is ConfigEntryState.LOADED


@pytest.mark.parametrize("name", ["Bench", "1bench", "", "a" * 33, "a-b", "a b", "ä"])
async def test_invalid_name_is_refused_before_probing(
    hass: HomeAssistant, controller: BootController, name: str
) -> None:
    result = await submit(hass, await start(hass), {CONF_NAME: name, CONF_PUBLIC_KEY: KEY})
    assert result["type"] is FlowResultType.FORM
    assert result["errors"] == {CONF_NAME: "invalid_name"}
    assert controller.asked == []


@pytest.mark.parametrize("name", ["a", "a_1", "z9_", "a" * 8])
async def test_valid_names_are_accepted(hass: HomeAssistant, name: str) -> None:
    async with BootController(socket_file(hass, name)):
        result = await submit(hass, await start(hass), {CONF_NAME: name, CONF_PUBLIC_KEY: KEY})
    assert result["type"] is FlowResultType.CREATE_ENTRY


@pytest.mark.parametrize("key", ["", "ab" * 31, "AB" * 32, "ab" * 33, "zz" * 32, "ab" * 31 + " a"])
async def test_invalid_public_key_is_refused_before_probing(
    hass: HomeAssistant, controller: BootController, key: str
) -> None:
    result = await submit(hass, await start(hass), {CONF_NAME: NAME, CONF_PUBLIC_KEY: key})
    assert result["errors"] == {CONF_PUBLIC_KEY: "invalid_public_key"}
    assert controller.asked == []


async def test_both_field_errors_are_reported_at_once(
    hass: HomeAssistant, controller: BootController
) -> None:
    result = await submit(hass, await start(hass), {CONF_NAME: "Bad", CONF_PUBLIC_KEY: "zz"})
    assert result["errors"] == {CONF_NAME: "invalid_name", CONF_PUBLIC_KEY: "invalid_public_key"}
    assert controller.asked == []


async def test_form_keeps_the_entered_values_after_an_error(
    hass: HomeAssistant, controller: BootController
) -> None:
    result = await submit(hass, await start(hass), {CONF_NAME: "Bad", CONF_PUBLIC_KEY: KEY})
    assert suggested(result) == {CONF_NAME: "Bad", CONF_PUBLIC_KEY: KEY}


async def test_field_errors_are_recoverable(
    hass: HomeAssistant, controller: BootController
) -> None:
    result = await submit(hass, await start(hass), {CONF_NAME: "Bad", CONF_PUBLIC_KEY: "zz"})
    result = await submit(hass, result, INPUT)
    assert result["type"] is FlowResultType.CREATE_ENTRY


async def test_cannot_connect_is_reported_then_recovers(hass: HomeAssistant) -> None:
    result = await submit(hass, await start(hass), INPUT)
    assert result["type"] is FlowResultType.FORM
    assert result["errors"] == {"base": "cannot_connect"}
    async with BootController(socket_file(hass)):
        result = await submit(hass, result, INPUT)
    assert result["type"] is FlowResultType.CREATE_ENTRY


@pytest.mark.parametrize(
    ("reply", "code"),
    [
        (b"garbage\n", "invalid_answer"),
        (encode(answer(slot="x")), "invalid_answer"),
        (encode(answer(OTHER_KEY)), "wrong_device"),
        (None, "cannot_connect"),
        (encode({"ok": False, "error": "unavailable"}), "cannot_connect"),
    ],
    ids=["garbage", "bad-observation", "wrong-device", "disconnect", "unavailable"],
)
async def test_probe_errors_are_reported_then_recover(
    hass: HomeAssistant, controller: BootController, reply: bytes | None, code: str
) -> None:
    controller.reply_with = reply
    result = await submit(hass, await start(hass), INPUT)
    assert result["errors"] == {"base": code}
    assert hass.config_entries.async_entries(DOMAIN) == []
    controller.reply_with = encode(answer())
    result = await submit(hass, result, INPUT)
    assert result["type"] is FlowResultType.CREATE_ENTRY


async def test_configured_public_key_aborts_before_probing(
    hass: HomeAssistant, controller: BootController
) -> None:
    make_entry(name="other").add_to_hass(hass)
    result = await submit(hass, await start(hass), INPUT)
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "already_configured"
    assert controller.asked == []


async def test_name_of_another_entry_is_refused(
    hass: HomeAssistant, controller: BootController
) -> None:
    make_entry(name=NAME, key=OTHER_KEY).add_to_hass(hass)
    result = await submit(hass, await start(hass), INPUT)
    assert result["errors"] == {CONF_NAME: "name_exists"}
    assert controller.asked == []


async def test_name_taken_while_probing_is_refused(
    hass: HomeAssistant, controller: BootController
) -> None:
    async def take() -> None:
        controller.before = None
        make_entry(name=NAME, key=OTHER_KEY).add_to_hass(hass)

    controller.before = take
    result = await submit(hass, await start(hass), INPUT)
    assert result["type"] is FlowResultType.FORM
    assert result["errors"] == {CONF_NAME: "name_exists"}
    assert len(hass.config_entries.async_entries(DOMAIN)) == 1


async def test_public_key_configured_while_probing_aborts(
    hass: HomeAssistant, controller: BootController
) -> None:
    async def take() -> None:
        controller.before = None
        make_entry(name="elsewhere").add_to_hass(hass)

    controller.before = take
    result = await submit(hass, await start(hass), INPUT)
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "already_configured"


async def test_parallel_flow_for_the_same_key_is_aborted_as_in_progress(
    hass: HomeAssistant, controller: BootController
) -> None:
    gate = asyncio.Event()

    async def hold() -> None:
        await gate.wait()

    controller.before = hold
    first = await start(hass)
    second = await start(hass)
    running = asyncio.create_task(submit(hass, first, INPUT))
    for _ in range(100):
        if controller.asked:
            break
        await asyncio.sleep(0.01)
    refused = await submit(hass, second, INPUT)
    assert refused["type"] is FlowResultType.ABORT
    assert refused["reason"] == "already_in_progress"
    gate.set()
    created = await running
    assert created["type"] is FlowResultType.CREATE_ENTRY


async def test_second_flow_after_the_first_finished_aborts_as_configured(
    hass: HomeAssistant, controller: BootController
) -> None:
    first = await start(hass)
    second = await start(hass)
    assert (await submit(hass, first, INPUT))["type"] is FlowResultType.CREATE_ENTRY
    refused = await submit(hass, second, INPUT)
    assert refused["type"] is FlowResultType.ABORT
    assert refused["reason"] == "already_configured"


async def test_two_devices_with_different_names_can_be_added(hass: HomeAssistant) -> None:
    async with (
        BootController(socket_file(hass, "one")),
        BootController(socket_file(hass, "two")) as two,
    ):
        two.reply_with = encode(answer(OTHER_KEY))
        first = await submit(hass, await start(hass), {CONF_NAME: "one", CONF_PUBLIC_KEY: KEY})
        second = await submit(
            hass, await start(hass), {CONF_NAME: "two", CONF_PUBLIC_KEY: OTHER_KEY}
        )
    assert first["type"] is second["type"] is FlowResultType.CREATE_ENTRY
    assert first["title"] == "OpenDot one"
    assert second["title"] == "OpenDot two"


async def reconfigure(
    entry: MockConfigEntry, hass: HomeAssistant
) -> config_entries.ConfigFlowResult:
    return await entry.start_reconfigure_flow(hass)


async def test_reconfigure_form_is_prefilled_with_the_name(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    result = await reconfigure(entry, hass)
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "reconfigure"
    assert suggested(result) == {CONF_NAME: NAME}
    schema = result["data_schema"]
    assert schema is not None
    assert {str(key) for key in schema.schema} == {CONF_NAME}


async def test_reconfigure_accepts_the_same_name(
    hass: HomeAssistant, entry: MockConfigEntry, controller: BootController
) -> None:
    result = await submit(hass, await reconfigure(entry, hass), {CONF_NAME: NAME})
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "reconfigure_successful"
    assert entry.data == INPUT


async def test_reconfigure_refuses_the_name_of_another_entry(
    hass: HomeAssistant, entry: MockConfigEntry, controller: BootController
) -> None:
    make_entry(name="taken", key=OTHER_KEY).add_to_hass(hass)
    before = len(controller.asked)
    result = await submit(hass, await reconfigure(entry, hass), {CONF_NAME: "taken"})
    assert result["errors"] == {CONF_NAME: "name_exists"}
    assert len(controller.asked) == before
    assert entry.data == INPUT


async def test_reconfigure_refuses_an_invalid_name(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    result = await submit(hass, await reconfigure(entry, hass), {CONF_NAME: "Not Valid"})
    assert result["errors"] == {CONF_NAME: "invalid_name"}
    assert entry.data == INPUT


async def test_reconfigure_name_taken_while_probing_is_refused(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    async with BootController(socket_file(hass, "fresh")) as fresh:

        async def take() -> None:
            fresh.before = None
            make_entry(name="fresh", key=OTHER_KEY).add_to_hass(hass)

        fresh.before = take
        result = await submit(hass, await reconfigure(entry, hass), {CONF_NAME: "fresh"})
    assert result["type"] is FlowResultType.FORM
    assert result["errors"] == {CONF_NAME: "name_exists"}
    assert entry.data == INPUT


@pytest.mark.parametrize(
    ("reply", "code"),
    [
        (b"garbage\n", "invalid_answer"),
        (encode(answer(OTHER_KEY)), "wrong_device"),
        (None, "cannot_connect"),
    ],
)
async def test_reconfigure_probe_errors_are_reported_then_recover(
    hass: HomeAssistant, entry: MockConfigEntry, reply: bytes | None, code: str
) -> None:
    async with BootController(socket_file(hass, "fresh")) as fresh:
        fresh.reply_with = reply
        result = await submit(hass, await reconfigure(entry, hass), {CONF_NAME: "fresh"})
        assert result["errors"] == {"base": code}
        assert entry.data == INPUT
        fresh.reply_with = encode(answer())
        result = await submit(hass, result, {CONF_NAME: "fresh"})
    assert result["type"] is FlowResultType.ABORT
    assert entry.data[CONF_NAME] == "fresh"


async def test_reconfigure_with_a_missing_socket_is_cannot_connect(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    result = await submit(hass, await reconfigure(entry, hass), {CONF_NAME: "nowhere"})
    assert result["errors"] == {"base": "cannot_connect"}


async def test_reconfigure_changes_only_the_name_and_reloads_with_the_new_socket(
    hass: HomeAssistant, entry: MockConfigEntry, controller: BootController
) -> None:
    entities = er.async_get(hass)
    devices = dr.async_get(hass)
    sensor = entities.async_get(SENSOR)
    assert sensor is not None
    device_id = sensor.device_id
    assert device_id is not None
    before = len(controller.asked)
    async with BootController(socket_file(hass, "renamed")) as renamed:
        result = await submit(hass, await reconfigure(entry, hass), {CONF_NAME: "renamed"})
        await hass.async_block_till_done()
        assert result["reason"] == "reconfigure_successful"
        assert len(renamed.asked) >= 2
    assert len(controller.asked) == before
    assert entry.data == {CONF_NAME: "renamed", CONF_PUBLIC_KEY: KEY}
    assert entry.unique_id == KEY
    assert entry.state is ConfigEntryState.LOADED
    renamed_sensor = entities.async_get(SENSOR)
    assert renamed_sensor is not None
    assert renamed_sensor.id == sensor.id
    assert renamed_sensor.device_id == device_id
    assert devices.async_get(device_id) is not None
    assert dr.async_entries_for_config_entry(devices, entry.entry_id)[0].id == device_id


async def test_reconfigure_renames_a_default_title(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    assert entry.title == "OpenDot bench"
    async with BootController(socket_file(hass, "renamed")):
        await submit(hass, await reconfigure(entry, hass), {CONF_NAME: "renamed"})
    assert entry.title == "OpenDot renamed"


async def test_reconfigure_keeps_a_title_chosen_by_the_user(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    hass.config_entries.async_update_entry(entry, title="Kitchen Echo")
    async with BootController(socket_file(hass, "renamed")):
        await submit(hass, await reconfigure(entry, hass), {CONF_NAME: "renamed"})
    assert entry.title == "Kitchen Echo"


async def test_reconfigure_of_a_renamed_title_with_the_same_name_keeps_it(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    hass.config_entries.async_update_entry(entry, title="Kitchen Echo")
    await submit(hass, await reconfigure(entry, hass), {CONF_NAME: NAME})
    assert entry.title == "Kitchen Echo"

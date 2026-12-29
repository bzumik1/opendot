import asyncio
from dataclasses import replace
from unittest.mock import patch

from freezegun.api import FrozenDateTimeFactory
import pytest
from pytest_homeassistant.common import MockConfigEntry
from pytest_homeassistant.typing import WebSocketGenerator

from custom_components.opendot_ota import (
    client as client_module,
    coordinator as coordinator_module,
)
from custom_components.opendot_ota.const import DOMAIN
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.helpers import issue_registry as ir
from homeassistant.setup import async_setup_component
from tests.controller import line
from tests.opendot_ota.conftest import Controller, refresh

NOTICE = "controller_silent"


def notice(hass: HomeAssistant) -> ir.IssueEntry | None:
    return ir.async_get(hass).async_get_issue(DOMAIN, NOTICE)


def shown(hass: HomeAssistant) -> bool:
    return (issue := notice(hass)) is not None and issue.active


async def wait(hass: HomeAssistant, freezer: FrozenDateTimeFactory, seconds: int) -> None:
    for _ in range(seconds):
        await refresh(hass, freezer, 1)


async def add(hass: HomeAssistant, **options: bool) -> MockConfigEntry:
    added = MockConfigEntry(domain=DOMAIN, title="OpenDot OTA", data={}, **options)
    added.add_to_hass(hass)
    await hass.config_entries.async_setup(added.entry_id)
    await hass.async_block_till_done()
    return added


@pytest.mark.parametrize(
    "answer",
    [None, b"", b"garbage\n", line({"ok": False, "error": "busy"})],
    ids=["away", "hung-up", "garbage", "refused"],
)
async def test_a_notice_appears_after_a_minute_and_leaves_with_the_next_good_answer(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    answer: bytes | None,
) -> None:
    if answer is None:
        await controller.stop()
    else:
        controller.raw["status"] = answer
    await wait(hass, freezer, 60)
    assert notice(hass) is None
    await wait(hass, freezer, 15)
    issue = notice(hass)
    assert issue is not None
    assert issue.is_fixable is False
    assert issue.is_persistent is False
    if answer is None:
        await controller.start()
    else:
        del controller.raw["status"]
    await wait(hass, freezer, 11)
    assert notice(hass) is None


async def test_a_controller_away_at_start_is_noticed_after_a_minute(
    hass: HomeAssistant, controller: Controller, freezer: FrozenDateTimeFactory
) -> None:
    await controller.stop()
    await add(hass)
    await wait(hass, freezer, 55)
    assert notice(hass) is None
    await wait(hass, freezer, 20)
    assert shown(hass)


async def test_a_slow_controller_is_noticed_only_when_it_answers_too_late(
    hass: HomeAssistant, entry: MockConfigEntry, controller: Controller
) -> None:
    reply = controller.answer
    delay = 0.01

    async def slow(request: str) -> bytes | None:
        await asyncio.sleep(delay)
        return await reply(request)

    async def poll_for(seconds: float) -> None:
        clock = hass.loop.time
        end = clock() + seconds
        while clock() < end:
            await entry.runtime_data.async_refresh()

    controller.answer = slow
    with (
        patch.object(client_module, "ANSWER_TIMEOUT", 0.05),
        patch.object(coordinator_module, "SILENCE_NOTICE", 0.2),
    ):
        await poll_for(0.4)
        assert notice(hass) is None
        delay = 0.1
        await poll_for(0.4)
        assert shown(hass)
    await asyncio.sleep(2 * delay)
    assert controller.open == 0


async def test_a_jump_of_the_wall_clock_brings_no_notice(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    await controller.stop()
    with patch.object(hass.loop, "time", return_value=hass.loop.time()):
        await entry.runtime_data.async_refresh()
        freezer.tick(3600)
        await entry.runtime_data.async_refresh()
    assert notice(hass) is None


async def test_short_restarts_never_add_up_to_a_notice(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    for _ in range(5):
        await controller.stop()
        await wait(hass, freezer, 50)
        assert notice(hass) is None
        await controller.start()
        await wait(hass, freezer, 11)
    assert notice(hass) is None


@pytest.mark.parametrize("action", ["async_unload", "async_remove"])
async def test_the_notice_leaves_with_the_entry(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    action: str,
) -> None:
    await controller.stop()
    await wait(hass, freezer, 80)
    assert shown(hass)
    await getattr(hass.config_entries, action)(entry.entry_id)
    await hass.async_block_till_done()
    await wait(hass, freezer, 80)
    assert notice(hass) is None


async def test_a_reload_removes_the_notice_and_starts_the_minute_again(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    await controller.stop()
    await wait(hass, freezer, 80)
    assert await hass.config_entries.async_reload(entry.entry_id)
    await hass.async_block_till_done()
    assert notice(hass) is None
    await wait(hass, freezer, 55)
    assert notice(hass) is None
    await wait(hass, freezer, 20)
    assert shown(hass)


async def test_an_answer_that_fails_during_the_unload_brings_no_notice_back(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
) -> None:
    await controller.stop()
    await wait(hass, freezer, 80)
    await controller.start()
    asked = asyncio.Event()
    release = asyncio.Event()

    async def hang_up(request: str) -> bytes | None:
        asked.set()
        await release.wait()
        return None

    controller.answer = hang_up
    polling = hass.async_create_task(entry.runtime_data.async_refresh())
    await asked.wait()
    assert await hass.config_entries.async_unload(entry.entry_id)
    release.set()
    await polling
    assert notice(hass) is None


@pytest.mark.parametrize("old_answers", [False, True], ids=["old-failure", "old-answer"])
async def test_a_late_result_for_the_previous_load_leaves_the_notice_alone(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    old_answers: bool,
) -> None:
    reply = controller.answer
    asked = asyncio.Event()
    release = asyncio.Event()

    async def hold_the_first(request: str) -> bytes | None:
        if asked.is_set():
            return None if old_answers else await reply(request)
        asked.set()
        await release.wait()
        return await reply(request) if old_answers else None

    controller.answer = hold_the_first
    old = entry.runtime_data
    polling = asyncio.create_task(old.async_refresh())
    await asked.wait()
    assert await hass.config_entries.async_reload(entry.entry_id)
    await hass.async_block_till_done()
    assert entry.runtime_data is not old
    with patch.object(coordinator_module, "SILENCE_NOTICE", 0):
        if old_answers:
            await entry.runtime_data.async_refresh()
            assert shown(hass)
        assert not polling.done()
        release.set()
        await polling
    assert old.last_update_success is old_answers
    assert shown(hass) is old_answers


async def test_polling_switched_off_and_on_while_the_notice_is_open(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    hass_ws_client: WebSocketGenerator,
) -> None:
    assert await async_setup_component(hass, "config", {})
    websocket = await hass_ws_client(hass)

    async def switch_polling(off: bool) -> None:
        await websocket.send_json_auto_id(
            {
                "type": "config_entries/update",
                "entry_id": entry.entry_id,
                "pref_disable_polling": off,
            }
        )
        assert (await websocket.receive_json())["success"]
        await hass.async_block_till_done()

    await controller.stop()
    await wait(hass, freezer, 80)
    assert shown(hass)
    await switch_polling(True)
    assert entry.state is ConfigEntryState.SETUP_RETRY
    assert notice(hass) is None
    await wait(hass, freezer, 80)
    assert notice(hass) is None
    await switch_polling(False)
    assert entry.state is ConfigEntryState.SETUP_RETRY
    assert notice(hass) is None
    await refresh(hass, freezer, 900)
    assert entry.state is ConfigEntryState.LOADED
    assert notice(hass) is None
    await wait(hass, freezer, 80)
    assert shown(hass)
    await controller.start()
    await wait(hass, freezer, 11)
    assert notice(hass) is None


@pytest.mark.parametrize("answers", [True, False], ids=["controller-back", "still-away"])
async def test_a_restart_of_home_assistant_while_the_notice_is_open(
    hass: HomeAssistant,
    controller: Controller,
    freezer: FrozenDateTimeFactory,
    answers: bool,
) -> None:
    ir.async_create_issue(
        hass,
        DOMAIN,
        NOTICE,
        is_fixable=False,
        severity=ir.IssueSeverity.WARNING,
        translation_key=NOTICE,
    )
    registry = ir.async_get(hass)
    registry.issues[(DOMAIN, NOTICE)] = replace(registry.issues[(DOMAIN, NOTICE)], active=False)
    if not answers:
        await controller.stop()
    await add(hass)
    assert not shown(hass)
    assert (notice(hass) is None) is answers
    await wait(hass, freezer, 80)
    assert shown(hass) is not answers
    assert (notice(hass) is None) is answers


async def test_without_polling_there_is_no_notice(
    hass: HomeAssistant, controller: Controller, freezer: FrozenDateTimeFactory
) -> None:
    added = await add(hass, pref_disable_polling=True)
    await controller.stop()
    await added.runtime_data.async_refresh()
    freezer.tick(120)
    await added.runtime_data.async_refresh()
    assert notice(hass) is None

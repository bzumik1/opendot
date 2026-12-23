from pytest_homeassistant.common import MockConfigEntry

from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from tests.opendot_boot.conftest import (
    OTHER_KEY,
    SENSOR,
    BootController,
    answer,
    encode,
    make_entry,
    socket_file,
)


async def test_setup_creates_the_sensor(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    assert entry.state is ConfigEntryState.LOADED
    state = hass.states.get(SENSOR)
    assert state is not None
    assert state.state == "committed"


async def test_unload_makes_the_sensor_unavailable_and_setup_restores_it(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    assert await hass.config_entries.async_unload(entry.entry_id)
    await hass.async_block_till_done()
    assert entry.state is ConfigEntryState.NOT_LOADED
    state = hass.states.get(SENSOR)
    assert state is not None
    assert state.state == "unavailable"
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    state = hass.states.get(SENSOR)
    assert state is not None
    assert state.state == "committed"


async def test_setup_without_controller_is_retried(hass: HomeAssistant) -> None:
    added = make_entry()
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert added.state is ConfigEntryState.SETUP_RETRY
    assert hass.states.get(SENSOR) is None


async def test_setup_with_invalid_answer_is_retried(
    hass: HomeAssistant, controller: BootController
) -> None:
    controller.reply_with = b"garbage\n"
    added = make_entry()
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert added.state is ConfigEntryState.SETUP_RETRY


async def test_setup_with_the_wrong_device_is_retried(
    hass: HomeAssistant, controller: BootController
) -> None:
    controller.reply_with = encode(answer(OTHER_KEY))
    added = make_entry()
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert added.state is ConfigEntryState.SETUP_RETRY


async def test_retried_setup_succeeds_once_the_controller_answers(
    hass: HomeAssistant, controller: BootController
) -> None:
    controller.reply_with = None
    added = make_entry()
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    controller.reply_with = encode(answer())
    await hass.config_entries.async_reload(added.entry_id)
    await hass.async_block_till_done()
    assert added.state is ConfigEntryState.LOADED


async def test_two_entries_use_their_own_sockets(
    hass: HomeAssistant, controller: BootController
) -> None:
    async with BootController(socket_file(hass, "second")) as second:
        second.reply_with = encode(answer(OTHER_KEY))
        first = make_entry()
        other = make_entry(name="second", key=OTHER_KEY)
        first.add_to_hass(hass)
        other.add_to_hass(hass)
        assert await hass.config_entries.async_setup(first.entry_id)
        await hass.async_block_till_done()
        assert first.state is ConfigEntryState.LOADED
        assert other.state is ConfigEntryState.LOADED
        assert controller.asked == ["observe"]
        assert second.asked == ["observe"]

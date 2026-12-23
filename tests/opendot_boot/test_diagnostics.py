import json
from typing import Any

from pytest_homeassistant.common import MockConfigEntry
from pytest_homeassistant.typing import ClientSessionGenerator

from custom_components.opendot_boot.diagnostics import async_get_config_entry_diagnostics
from homeassistant.components.diagnostics import REDACTED
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.setup import async_setup_component
from tests.opendot_boot.conftest import BOOT_ID, FIT, KEY, NAME, SYSTEM, make_entry

SECRETS = (KEY, BOOT_ID, '"bench"', "OpenDot bench")


def assert_secrets_absent(data: Any) -> None:
    text = json.dumps(data)
    for secret in SECRETS:
        assert secret not in text


async def test_diagnostics_hide_identifying_values(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert_secrets_absent(data)
    assert data["entry"]["title"] == REDACTED
    assert data["entry"]["unique_id"] == REDACTED
    assert data["entry"]["data"] == {"name": REDACTED, "public_key": REDACTED}
    assert data["observation"]["boot_id"] == REDACTED


async def test_diagnostics_keep_hashes_slot_and_state(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    data = await async_get_config_entry_diagnostics(hass, entry)
    assert data["entry"]["state"] == "loaded"
    assert data["entry"]["version"] == 1
    assert data["controller"] == {"last_update_success": True, "update_interval": 60.0}
    assert data["observation"] == {
        "standing": "committed",
        "boot_id": REDACTED,
        "slot": "a",
        "reason": "normal",
        "fail_count": 0,
        "boot_seq": 5,
        "current_seq": 5,
        "fit_sha256": FIT,
        "system_bytes": 4096,
        "system_sha256": SYSTEM,
    }


async def test_diagnostics_of_an_entry_that_is_not_loaded(hass: HomeAssistant) -> None:
    added = make_entry()
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert added.state is ConfigEntryState.SETUP_RETRY
    data = await async_get_config_entry_diagnostics(hass, added)
    assert data == {
        "entry": {
            "state": "setup_retry",
            "version": 1,
            "title": REDACTED,
            "unique_id": REDACTED,
            "data": {"name": REDACTED, "public_key": REDACTED},
        }
    }
    assert_secrets_absent(data)
    assert NAME not in json.dumps(data)


async def test_download_hides_identifying_values_and_keeps_hashes(
    hass: HomeAssistant, hass_client: ClientSessionGenerator, entry: MockConfigEntry
) -> None:
    assert await async_setup_component(hass, "diagnostics", {})
    await hass.async_block_till_done()
    client = await hass_client()
    response = await client.get(f"/api/diagnostics/config_entry/{entry.entry_id}")
    assert response.status == 200
    payload = await response.json()
    assert_secrets_absent(payload["data"])
    assert payload["data"]["observation"]["fit_sha256"] == FIT
    assert payload["data"]["observation"]["slot"] == "a"
    assert payload["data"] == json.loads(
        json.dumps(await async_get_config_entry_diagnostics(hass, entry))
    )


async def test_download_of_an_entry_that_is_not_loaded(
    hass: HomeAssistant, hass_client: ClientSessionGenerator
) -> None:
    added = make_entry()
    added.add_to_hass(hass)
    assert not await hass.config_entries.async_setup(added.entry_id)
    assert await async_setup_component(hass, "diagnostics", {})
    await hass.async_block_till_done()
    client = await hass_client()
    response = await client.get(f"/api/diagnostics/config_entry/{added.entry_id}")
    assert response.status == 200
    payload = await response.json()
    assert "observation" not in payload["data"]
    assert_secrets_absent(payload["data"])

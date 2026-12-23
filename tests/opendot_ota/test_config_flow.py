from pytest_homeassistant.common import MockConfigEntry

from custom_components.opendot_ota.const import DOMAIN
from homeassistant import config_entries
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.data_entry_flow import FlowResultType
from tests.controller import line
from tests.opendot_ota.conftest import Controller


async def start_user(hass: HomeAssistant) -> config_entries.ConfigFlowResult:
    return await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": config_entries.SOURCE_USER}
    )


async def test_user_step_shows_a_form_without_fields(
    hass: HomeAssistant, controller: Controller
) -> None:
    result = await start_user(hass)
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "user"
    assert result["errors"] == {}
    assert not result.get("data_schema")
    assert controller.asked == []


async def test_user_step_creates_the_entry_when_the_controller_answers(
    hass: HomeAssistant, controller: Controller
) -> None:
    result = await start_user(hass)
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["title"] == "OpenDot OTA"
    assert result["data"] == {}
    assert "status" in controller.asked
    await hass.async_block_till_done()
    [entry] = hass.config_entries.async_entries(DOMAIN)
    assert entry.state is ConfigEntryState.LOADED


async def test_user_step_reports_cannot_connect_then_recovers(
    hass: HomeAssistant, controller: Controller
) -> None:
    await controller.stop()
    result = await start_user(hass)
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "user"
    assert result["errors"] == {"base": "cannot_connect"}
    await controller.start()
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["type"] is FlowResultType.CREATE_ENTRY


async def test_user_step_reports_cannot_connect_for_a_malformed_answer(
    hass: HomeAssistant, controller: Controller
) -> None:
    controller.devices = [{"id": 5}]
    result = await start_user(hass)
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["errors"] == {"base": "cannot_connect"}
    assert hass.config_entries.async_entries(DOMAIN) == []


async def test_user_step_reports_cannot_connect_for_a_refusal(
    hass: HomeAssistant, controller: Controller
) -> None:
    controller.raw["status"] = line({"ok": False, "error": "busy"})
    result = await start_user(hass)
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["errors"] == {"base": "cannot_connect"}


async def test_second_user_flow_is_refused_as_single_instance(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    result = await start_user(hass)
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "single_instance_allowed"


async def test_reconfigure_shows_a_form_with_no_fields(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    result = await entry.start_reconfigure_flow(hass)
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "reconfigure"
    assert result["errors"] == {}
    assert not result.get("data_schema")


async def test_reconfigure_reports_cannot_connect_then_reloads_the_entry(
    hass: HomeAssistant, entry: MockConfigEntry, controller: Controller
) -> None:
    await controller.stop()
    result = await entry.start_reconfigure_flow(hass)
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["type"] is FlowResultType.FORM
    assert result["errors"] == {"base": "cannot_connect"}
    await controller.start()
    before = controller.asked.count("status")
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "reconfigure_successful"
    await hass.async_block_till_done()
    assert entry.state is ConfigEntryState.LOADED
    assert controller.asked.count("status") > before + 1
    assert entry.data == {}
    assert entry.title == "OpenDot OTA"


async def test_reconfigure_with_malformed_answer_keeps_the_entry_as_it_was(
    hass: HomeAssistant, entry: MockConfigEntry, controller: Controller
) -> None:
    controller.devices = ["x"]
    result = await entry.start_reconfigure_flow(hass)
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["errors"] == {"base": "cannot_connect"}
    assert entry.state is ConfigEntryState.LOADED
